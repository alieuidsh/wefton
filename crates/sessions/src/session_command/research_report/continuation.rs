//! A turn that ends without an answer: the runtime stopped with no final text
//! (often with a command it had put in the background), so nobody is left to
//! go on with the task. The host says what happened in the same conversation
//! and lets the agent finish, a bounded number of times.

#[cfg(test)]
use super::tests::{assert_first_notice, with_notice_host};
use super::*;
use wefton_contracts::turn_contract::{CleanupStatus, TurnStatus};
use wefton_contracts::{proto_envelope::EnvelopeInput, proto_vocab::MessageType};
use wefton_foundation::core_error::JsonNumber;
use wefton_foundation::git_repo::GitRepo;
use wefton_messages::turn_count::{self, Delivery, Outcome, Unanswered};
use wefton_state_ports::store::{StorePort, StoredRecord};

const COLLECTION: &str = turn_count::COLLECTION;
pub(crate) const REVIEW_RUNTIME_RESUMES: &str = "review-runtime-resumes";
const MAX_LISTED_FILES: usize = 20;
/// Untracked files are told apart by their content up to this much in all,
/// and by size and time beyond it.
const HASHED_BYTES: usize = 16 * 1024 * 1024;
const HASHED_FILES: usize = 2_000;

/// Why a turn that ended has no answer, or `None` when it has one or failed
/// for another reason. It counts only with its processes proven gone: nothing
/// else may still be writing.
pub(crate) fn unanswered(result: &TurnResult) -> Option<&'static str> {
    if result.status != TurnStatus::Failed || result.cleanup != CleanupStatus::VerifiedStopped {
        return None;
    }
    match result.reason.as_deref() {
        Some("IncompleteReply") => Some("incomplete_reply"),
        Some("EmptyReply") => Some("empty_reply"),
        _ => None,
    }
}

fn number(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

fn count_of(row: &StoredRecord, name: &str) -> u64 {
    match row.fields.get(name) {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => *value,
        _ => 0,
    }
}

/// What the worktree holds: the newest commit, the uncommitted files and a
/// digest of both with the uncommitted content.
struct Worktree {
    newest: String,
    uncommitted: Vec<String>,
    digest: String,
}

fn git(
    coordinator: &SessionCoordinator,
    folder: &Path,
    args: &[&str],
    whose: &GitRepo,
) -> Option<Vec<u8>> {
    let args: Vec<String> = args.iter().map(|arg| (*arg).to_string()).collect();
    coordinator
        ._git_run
        .run_git(folder, &args, &coordinator._child_env, None, whose)
        .ok()
        .filter(|output| output.exit_code == 0)
        .map(|output| output.stdout)
}

/// A line for every file git does not track (ignored ones are left out): its
/// name, size and content.
fn untracked(coordinator: &SessionCoordinator, folder: &Path, whose: &GitRepo) -> Option<Vec<u8>> {
    let listed = git(
        coordinator,
        folder,
        &["ls-files", "--others", "--exclude-standard", "-z"],
        whose,
    )?;
    let fs = coordinator._store.filesystem();
    let root = super::boundary(fs, folder).ok();
    let mut lines = Vec::new();
    let mut left = HASHED_BYTES;
    let names = listed
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty());
    for (index, name) in names.enumerate() {
        lines.extend_from_slice(name);
        if index >= HASHED_FILES {
            continue;
        }
        let relative = PathBuf::from(String::from_utf8_lossy(name).into_owned());
        let content = root
            .as_ref()
            .and_then(|root| root.read_bounded(&relative, left).ok());
        match content {
            Some(content) => {
                left = left.saturating_sub(content.len());
                lines.extend_from_slice(
                    format!(
                        " {} {}\n",
                        content.len(),
                        wefton_foundation::sha256_hex(&content)
                    )
                    .as_bytes(),
                );
            }
            None => {
                let stat = fs.entry_stat_with_len(&folder.join(&relative)).ok();
                let seen = stat.map(|(stat, length)| (length, stat.modified));
                lines.extend_from_slice(format!(" {seen:?}\n").as_bytes());
            }
        }
    }
    Some(lines)
}

fn worktree(coordinator: &SessionCoordinator, agent_id: &str) -> Option<Worktree> {
    let agent = coordinator._services.get_agent(agent_id).ok()?;
    let JsonValue::Object(fields) = &agent else {
        return None;
    };
    let folder = PathBuf::from(text(fields, "worktree")?);
    let project = text(fields, "projectId").unwrap_or_default().to_string();
    let whose = super::super::seat_repo_for(coordinator, &project, &folder);
    let newest = git(
        coordinator,
        &folder,
        &["log", "-1", "--format=%H %s"],
        &whose,
    )?;
    let status = git(
        coordinator,
        &folder,
        &["-c", "core.quotePath=false", "status", "--porcelain=v1"],
        &whose,
    )?;
    let diff = git(
        coordinator,
        &folder,
        &["diff", "HEAD", "--no-ext-diff"],
        &whose,
    )
    .unwrap_or_default();
    let mut all = newest.clone();
    all.extend_from_slice(&status);
    all.extend_from_slice(&diff);
    all.extend(untracked(coordinator, &folder, &whose)?);
    Some(Worktree {
        newest: String::from_utf8_lossy(&newest).trim().to_string(),
        uncommitted: String::from_utf8_lossy(&status)
            .lines()
            .map(str::to_string)
            .collect(),
        digest: wefton_foundation::sha256_hex(&all),
    })
}

fn worktree_text(state: Option<&Worktree>) -> String {
    let Some(state) = state else {
        return "The worktree could not be read. / 無法讀取工作目錄。".into();
    };
    let mut files = state
        .uncommitted
        .iter()
        .take(MAX_LISTED_FILES)
        .cloned()
        .collect::<Vec<_>>()
        .join("\n");
    if state.uncommitted.len() > MAX_LISTED_FILES {
        files.push_str("\n...");
    }
    if files.is_empty() {
        files = "none / 無".into();
    }
    format!(
        "Newest commit / 最新提交: {}\nUncommitted files / 未提交的檔案:\n{files}",
        state.newest
    )
}

fn happened(reason: &str, running: &[String]) -> String {
    if running.is_empty() {
        format!(
            "Your turn ended without an answer ({reason}). / 你的回合結束時沒有回覆（{reason}）。"
        )
    } else {
        let count = running.len();
        let names = running.join(", ");
        format!(
            "Your turn ended while {count} command(s) were still running ({names}; {reason}). / 你的回合結束時仍有 {count} 個指令在執行（{names}；{reason}）。"
        )
    }
}

const RULE: &str = "A turn is over when you answer: everything still running is ended with it and nothing wakes you. Run long commands in the foreground or wait for them in the same turn.\n回覆之後回合就結束：仍在執行的指令會一起被終止，也沒有任何東西會再叫醒你。長時間的指令請在前景執行，或在同一回合內等它完成。";

/// What a continued agent is told: what happened, the rule, its worktree.
fn situation(reason: &str, running: &[String], state: Option<&Worktree>) -> String {
    format!(
        "{}\n{RULE}\n{}",
        happened(reason, running),
        worktree_text(state)
    )
}

/// An answered turn ends the row of unanswered ones.
pub(super) fn answered(coordinator: &SessionCoordinator, turn: &TurnRequest) {
    let reset = || -> Result<(), WeftonError> {
        let store = coordinator._store.project_store(&turn.project_id)?;
        for row in store.list(COLLECTION, &|row| {
            text(&row.fields, "agentId") == Some(turn.agent_id.as_str())
                && count_of(row, "count") > 0
        })? {
            store.update(COLLECTION, &row.id, Some(row.version), &mut |current| {
                current.fields.insert("count".into(), number(0));
                current.fields.insert("told".into(), number(0));
                current.fields.insert("owed".into(), number(0));
                Ok(Some(current.clone()))
            })?;
        }
        Ok(())
    };
    // A row left counting only tells the leader one turn earlier.
    if let Err(error) = reset() {
        wefton_foundation::eprintln_clean!(
            "turn_continuation_reset_failed: {}",
            stable_reason(&error)
        );
    }
}

fn leader_of(
    coordinator: &SessionCoordinator,
    store: &dyn StorePort,
    project: &str,
) -> Result<Option<String>, WeftonError> {
    Ok(
        match wefton_state_ports::leader_inbox::leader_of_record(store, project)? {
            Some(leader) => Some(leader),
            None => coordinator._services.current_leader(project)?,
        },
    )
}

struct Send<'a> {
    from: String,
    to: String,
    message_type: MessageType,
    body: Vec<(&'a str, JsonValue)>,
    key: String,
    task_id: String,
    correlation: String,
}

fn send(
    coordinator: &SessionCoordinator,
    project: &str,
    message: Send<'_>,
) -> Result<(), WeftonError> {
    let response = message.message_type == MessageType::Question;
    let input = EnvelopeInput {
        project_id: project.into(),
        from: message.from,
        to: message.to,
        message_type: message.message_type,
        body: message
            .body
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect(),
        idempotency_key: message.key.clone(),
        task_id: Some(message.task_id),
        thread_id: None,
        correlation_id: Some(message.correlation),
        priority: None,
        response_required: Some(response),
        message_id: Some(format!(
            "msg_{}",
            &wefton_foundation::sha256_hex(message.key.as_bytes())[..32]
        )),
        context_policy: response.then_some(wefton_contracts::proto_vocab::ContextPolicy::Continue),
    };
    if response {
        coordinator._services.send(&input)?;
    } else {
        wefton_feature_ports::notice_policy::send_addressed_user_notice(
            coordinator._services.as_ref(),
            &input,
        )?;
    }
    Ok(())
}

struct Told<'a> {
    agent: &'a str,
    task_id: &'a str,
    reason: &'a str,
    correlation: &'a str,
}

fn blocker(
    coordinator: &SessionCoordinator,
    project: &str,
    told: &Told<'_>,
    key: &str,
    leader: &str,
) -> Result<(), WeftonError> {
    let Told {
        agent,
        task_id,
        reason,
        correlation,
    } = told;
    let show =
        wefton_foundation::next_command::PrintedCommand::wefton(&["task", "show"]).arg(task_id);
    let message = format!(
        "BLOCKER: {agent} ended turn after turn on task {task_id} without an answer ({reason}); the host stopped continuing it. Read `{show}`, then send the work again or give it to another agent. / {agent} 在任務 {task_id} 上一再沒有回覆就結束回合（{reason}），系統不再自動接續。請查看 `{show}`，再重新派工或改派他人。"
    );
    send(
        coordinator,
        project,
        Send {
            from: (*agent).into(),
            to: leader.into(),
            message_type: MessageType::Blocker,
            body: vec![
                ("kind", JsonValue::String("turn_unanswered".into())),
                ("text", JsonValue::String(message)),
                ("hops", number(0)),
            ],
            key: key.into(),
            task_id: (*task_id).into(),
            correlation: (*correlation).into(),
        },
    )
}

/// Tells the leaders that could not be found when the limit was reached.
pub(super) fn tell_owed(
    coordinator: &SessionCoordinator,
    project: &str,
) -> Result<(), WeftonError> {
    let store = coordinator._store.project_store(project)?;
    let rows = turn_count::owed(store, project)?;
    if rows.is_empty() {
        return Ok(());
    }
    let Some(leader) = leader_of(coordinator, store, project)? else {
        return Ok(());
    };
    for row in rows {
        let field = |name: &str| text(&row.fields, name).unwrap_or_default().to_string();
        let (agent, task_id) = (field("agentId"), field("taskId"));
        let (reason, correlation) = (field("reason"), field("messageId"));
        let told = Told {
            agent: &agent,
            task_id: &task_id,
            reason: &reason,
            correlation: &correlation,
        };
        turn_count::tell_owed(store, project, &row.id, &leader, &mut |delivery| {
            let Delivery::Blocker { key, leader } = delivery else {
                return Ok(());
            };
            blocker(coordinator, project, &told, key, leader)
        })?;
    }
    Ok(())
}

pub(super) fn go_on_checked(
    coordinator: &SessionCoordinator,
    agent: &JsonValue,
    turn: &TurnRequest,
    reason: &str,
    running: &[String],
) -> Result<bool, WeftonError> {
    let JsonValue::Object(agent) = agent else {
        return Ok(false);
    };
    let role = text(agent, "role");
    if !matches!(role, Some("worker" | "engineer" | "researcher")) {
        return Ok(false);
    }
    let store = coordinator._store.project_store(&turn.project_id)?;
    let Some(source) = store.get("messages", &turn.message_id)? else {
        return Ok(false);
    };
    let Some(task_id) = text(&source.fields, "task_id") else {
        return Ok(false);
    };
    let Some(task) = store.get("tasks", task_id)? else {
        return Ok(false);
    };
    if !matches!(
        text(&task.fields, "state"),
        Some("ASSIGNED" | "IN_PROGRESS")
    ) || text(&task.fields, "assignee") != Some(turn.agent_id.as_str())
        || matches!(task.fields.get("blocked"), Some(JsonValue::Bool(true)))
    {
        return Ok(false);
    }
    // A continuation answers for the message the first turn answered for.
    let origin = match source.fields.get("body") {
        Some(JsonValue::Object(body)) if text(body, "kind") == Some("worker_completion") => {
            text(&source.fields, "correlation_id").unwrap_or(&turn.message_id)
        }
        _ => &turn.message_id,
    };
    let leader = leader_of(coordinator, store, &turn.project_id)?;
    let from = match text(&source.fields, "from").filter(|from| *from != turn.agent_id) {
        Some(from) => from.to_string(),
        None => match &leader {
            Some(leader) => leader.clone(),
            None => return Ok(false),
        },
    };
    let held = coordinator._held.as_ref();
    let running = scrubbed(coordinator, running);
    let state = worktree(coordinator, &turn.agent_id);
    let finish = if role == Some("researcher") {
        "Finish the task and answer with your report.\n完成任務後請直接回覆你的報告。".into()
    } else if cfg!(windows) {
        format!(
            "Finish the task, then end your reply with `TASK_REPORT {task_id}: COMPLETE tip=<commit> <one sentence>`.\n完成任務後，回覆的最後一行請寫上述 TASK_REPORT。"
        )
    } else {
        format!(
            "Finish the task, then end your reply with `TASK_REPORT {task_id}: COMPLETE <one sentence>`, or `TASK_REPORT {task_id}: PARTIAL <what is left>`.\n完成任務後，回覆的最後一行請寫上述 TASK_REPORT。"
        )
    };
    let message = wefton_foundation::redact::scrub_secrets(
        &format!("{}\n{finish}", situation(reason, &running, state.as_ref())),
        held,
    );
    let told = Told {
        agent: &turn.agent_id,
        task_id,
        reason,
        correlation: &turn.message_id,
    };
    let unanswered = unanswered_turn(turn, &task, reason, &running, state.as_ref(), false);
    let outcome = super::intent::retried(coordinator, || {
        turn_count::record(
            store,
            &unanswered,
            leader.as_deref(),
            &mut |delivery| match delivery {
                Delivery::Ask { key } => send(
                    coordinator,
                    &turn.project_id,
                    Send {
                        from: from.clone(),
                        to: turn.agent_id.clone(),
                        message_type: MessageType::Question,
                        body: vec![
                            ("kind", JsonValue::String("worker_completion".into())),
                            ("continuation", JsonValue::Bool(true)),
                            ("text", JsonValue::String(message.clone())),
                        ],
                        key: key.clone(),
                        task_id: task_id.into(),
                        correlation: origin.to_string(),
                    },
                ),
                Delivery::Blocker { key, leader } => {
                    blocker(coordinator, &turn.project_id, &told, key, leader)
                }
            },
        )
    })?;
    // Owed: the runner tells the leader as soon as there is one.
    Ok(outcome != Outcome::Owed)
}

fn scrubbed(coordinator: &SessionCoordinator, running: &[String]) -> Vec<String> {
    running
        .iter()
        .map(|name| wefton_foundation::redact::scrub_secrets(name, coordinator._held.as_ref()))
        .collect()
}

fn unanswered_turn<'a>(
    turn: &'a TurnRequest,
    task: &'a StoredRecord,
    reason: &'a str,
    running: &[String],
    state: Option<&'a Worktree>,
    review: bool,
) -> Unanswered<'a> {
    Unanswered {
        project: &turn.project_id,
        agent_id: &turn.agent_id,
        task_id: &task.id,
        epoch: count_of(task, "ownerEpoch"),
        revision: count_of(task, "reportRevision"),
        turn_id: &turn.turn_id,
        message_id: &turn.message_id,
        reason,
        running: running.len() as u64,
        digest: state.map_or("", |state| state.digest.as_str()),
        review,
    }
}

/// The reviewer's turn of the same: asked again for the verdict in the same
/// conversation. False when the limit is reached, so the usual handling of a
/// missing verdict takes over.
pub(crate) fn go_on_review(
    coordinator: &SessionCoordinator,
    turn: &TurnRequest,
    (task_id, revision): (&str, u64),
    reason: &str,
    running: &[String],
    from: &str,
    resume_runtime: Option<&str>,
) -> Result<bool, WeftonError> {
    let store = coordinator._store.project_store(&turn.project_id)?;
    let Some(task) = store.get("tasks", task_id)? else {
        return Ok(false);
    };
    let running = scrubbed(coordinator, running);
    let state = worktree(coordinator, &turn.agent_id);
    let message = wefton_foundation::redact::scrub_secrets(
        &format!(
            "{}\nFinish the review and end your reply with your verdict line for task {task_id}.\n請完成審查，並在回覆最後寫出任務 {task_id} 的 verdict 行。",
            situation(reason, &running, state.as_ref())
        ),
        coordinator._held.as_ref(),
    );
    let unanswered = unanswered_turn(turn, &task, reason, &running, state.as_ref(), true);
    let outcome = super::intent::retried(coordinator, || {
        turn_count::record(store, &unanswered, None, &mut |delivery| {
            let Delivery::Ask { key } = delivery else {
                return Ok(());
            };
            if let Some(runtime) = resume_runtime {
                let id = format!(
                    "msg_{}",
                    &wefton_foundation::sha256_hex(key.as_bytes())[..32]
                );
                store.insert(
                    REVIEW_RUNTIME_RESUMES,
                    &wefton_state_ports::store::InsertRecord {
                        id,
                        fields: [("runtimeSessionId".into(), JsonValue::String(runtime.into()))]
                            .into(),
                    },
                )?;
            }
            send(
                coordinator,
                &turn.project_id,
                Send {
                    from: from.into(),
                    to: turn.agent_id.clone(),
                    message_type: MessageType::Question,
                    body: vec![
                        ("kind", JsonValue::String("verdict_correction".into())),
                        ("text", JsonValue::String(message.clone())),
                        ("taskId", JsonValue::String(task_id.into())),
                        ("reportRevision", number(revision)),
                        ("hops", number(0)),
                    ],
                    key: key.clone(),
                    task_id: task_id.into(),
                    correlation: turn.message_id.clone(),
                },
            )
        })
    })?;
    Ok(outcome != Outcome::LimitReached)
}

/// Tells the leader of a verdict the host holds and could not record.
/// Without the task or a leader nothing is written and `Ok(false)` leaves the
/// notice owed; both the notice and its invariant keyed audit must succeed
/// before the caller marks the intent `told`.
pub(super) fn verdict_unrecorded(
    coordinator: &SessionCoordinator,
    turn: &TurnRequest,
    reason: &str,
    settled_early: bool,
) -> Result<bool, WeftonError> {
    let store = coordinator._store.project_store(&turn.project_id)?;
    let task_id = store
        .get("messages", &turn.message_id)?
        .and_then(|row| text(&row.fields, "task_id").map(str::to_string));
    let Some(task_id) = task_id else {
        return Ok(false);
    };
    if store.get("tasks", &task_id)?.is_none() {
        return Ok(false);
    }
    let Some(leader) = leader_of(coordinator, store, &turn.project_id)? else {
        return Ok(false);
    };
    let key = format!("verdict-unrecorded:{}", turn.turn_id);
    let message_id = format!(
        "msg_{}",
        &wefton_foundation::sha256_hex(key.as_bytes())[..32]
    );
    if store.get("messages", &message_id)?.is_none() {
        let agent = &turn.agent_id;
        let message = if settled_early {
            let inspect =
                wefton_foundation::next_command::PrintedCommand::wefton(&["task", "show"])
                    .arg(&task_id)
                    .flag("project", &turn.project_id)
                    .flag("actor", format!("agent:{leader}"));
            format!(
                "BLOCKER: the verdict of {agent} for task {task_id} could not be recorded ({reason}). The draft is settled and kept; nothing is retried. / {agent} 對任務 {task_id} 的審查結果無法寫入（{reason}）。草稿已結算保存，不再重試。\n{inspect}"
            )
        } else {
            format!(
                "The verdict of {agent} for task {task_id} is pending ({reason}). Its reply is kept and the runner records it by itself: tried again every hour and at every runner start, so nobody has to type it. / {agent} 對任務 {task_id} 的審查結果無法寫入（{reason}）。回覆已保存，執行器每小時及每次啟動時會自動再寫入，不需要任何人重打。"
            )
        };
        send(
            coordinator,
            &turn.project_id,
            Send {
                from: agent.clone(),
                to: leader,
                message_type: if settled_early {
                    MessageType::Blocker
                } else {
                    MessageType::Info
                },
                body: vec![
                    ("kind", JsonValue::String("review_no_verdict".into())),
                    ("text", JsonValue::String(message)),
                    ("hops", number(0)),
                ],
                key: key.clone(),
                task_id: task_id.clone(),
                correlation: turn.message_id.clone(),
            },
        )?;
    }
    super::append_audit(
        coordinator,
        turn,
        "review.verdict_unrecorded",
        std::collections::BTreeMap::from([
            ("taskId".into(), JsonValue::String(task_id)),
            ("leaderNotified".into(), JsonValue::Bool(true)),
            ("outboxKey".into(), JsonValue::String(key)),
        ]),
    )?;
    Ok(true)
}

#[test]
fn continuation_blocker_notice_replay_keeps_one_copy() {
    with_notice_host(|host| {
        for reason in ["original", "changed"] {
            let told = Told {
                agent: "a1",
                task_id: "task-1",
                reason,
                correlation: "m1",
            };
            blocker(host, "p1", &told, "blocker:t1", "leader").unwrap();
        }
        assert_first_notice(host, "blocker:t1");
    });
}

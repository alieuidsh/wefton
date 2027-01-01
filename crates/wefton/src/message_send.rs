//! `wefton message send <agent> <text>`: the leader's sentence to an agent. It reaches the
//! running turn when the agent's tool can take it, and the next turn otherwise. The answer
//! says which of the two happened.

use std::io::Write;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use wefton_cli::cli_output::ExitCode;
use wefton_cli::ui_text::pick;
use wefton_contracts::proto_envelope::EnvelopeInput;
use wefton_contracts::proto_vocab::{ContextPolicy, MessageType};
use wefton_feature_ports::commands::GlobalContext;
use wefton_feature_ports::messages::MessageService;
use wefton_feature_ports::projects::ProjectService as _;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_messages::task_message::{
    FOR_WORK_OF, REOPENED_TASK, RUNNING_TURN, RUNNING_TURN_MESSAGE, STEER_KIND,
};
use wefton_sessions::session_command::steer::{NEXT_TURN, NOT_TAKEN};
use wefton_state_ports::store::{StorePort, StoredRecord};

use crate::n01_commands::shared::{
    Flags, agents_of, canonical_actor, inputs_of, io_failure, leadership_of, usage, with_services,
};

const MAX_TEXT_BYTES: usize = 4000;
const DEFAULT_WAIT_SECONDS: u64 = 15;

fn refused(reason: &str, message: String) -> WeftonError {
    WeftonError {
        code: ErrorCode::Forbidden,
        message,
        details: [("reason".to_owned(), JsonValue::String(reason.into()))].into(),
    }
}

/// A sentence is plain text: line breaks and tabs are the only control characters.
fn check_text(text: &str) -> Result<(), WeftonError> {
    if text.trim().is_empty() {
        return Err(usage("the text is empty / 文字是空的"));
    }
    if text.len() > MAX_TEXT_BYTES {
        return Err(refused(
            "refused",
            format!(
                "refused: the text is longer than {MAX_TEXT_BYTES} bytes / 已拒絕：文字超過 {MAX_TEXT_BYTES} 位元組"
            ),
        ));
    }
    if text
        .chars()
        .any(|c| c.is_control() && c != '\n' && c != '\t')
    {
        return Err(refused(
            "refused",
            "refused: the text holds control characters / 已拒絕：文字含控制字元".into(),
        ));
    }
    Ok(())
}

fn field(store: &dyn StorePort, collection: &str, id: &str, key: &str) -> Option<JsonValue> {
    store.get(collection, id).ok()??.fields.remove(key)
}

/// The id of the turn that takes sentences, if the agent is in one.
struct Held<'a> {
    task: &'a str,
    recipient: &'a str,
    holder: &'a str,
    text: &'a str,
    project: &'a str,
    actor: &'a str,
    data_dir: Option<&'a str>,
}

/// Words about a task go to the seat that holds it: the answer is that
/// command, and no turn is started at the seat that no longer does.
fn not_the_holder(held: &Held<'_>) -> WeftonError {
    let Held {
        task,
        recipient,
        holder,
        project,
        actor,
        ..
    } = held;
    // Flags first with `--` when the holder starts with a dash, else the
    // holder and text first.
    let mut send = wefton_foundation::next_command::PrintedCommand::wefton(&["message", "send"]);
    if !holder.starts_with('-') {
        send = send.arg(holder).arg(held.text);
    }
    send = send
        .flag("task", task)
        .flag("project", project)
        .flag("actor", actor)
        .opt_flag("data-dir", held.data_dir);
    if holder.starts_with('-') {
        send = send.dash().arg(holder).arg(held.text);
    }
    let command = send.to_string();
    refused(
        "task_held_by_another",
        format!(
            "refused: {recipient} does not hold task {task}; {holder} holds it now, nothing was sent. Run: `{command}` / 已拒絕：{recipient} 目前不持有任務 {task}；持有者是 {holder}，沒有送出任何訊息。請執行上面的指令"
        ),
    )
}

fn running_turn(store: &dyn StorePort, agent: &str) -> Option<String> {
    match field(store, "agents", agent, RUNNING_TURN) {
        Some(JsonValue::String(id)) => Some(id),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Steered,
    Queued,
    NextTurn,
    Idle,
    TurnEnded,
}

impl Outcome {
    fn code(self) -> &'static str {
        match self {
            Outcome::Steered => "steered",
            Outcome::Queued | Outcome::NextTurn | Outcome::Idle => "queued",
            Outcome::TurnEnded => "turn_ended",
        }
    }
    /// The same words in English and in Traditional Chinese. A word for
    /// a task names when it will be read and that the task will not be
    /// merged before; a reopened task says so first. Both flags come
    /// from the stored message row, never from the command's flags: a
    /// word that holds no task (a reviewer word, an information-only
    /// word) promises no merge wait.
    fn words(self, scoped: bool, reopened: bool) -> (String, String) {
        let (english, chinese): (&str, &str) = match self {
            Outcome::Steered => ("Delivered into the running turn.", "已送進進行中的回合。"),
            Outcome::Queued | Outcome::Idle if scoped => (
                "Queued for the next turn of this task.",
                "已排入佇列，將在這件任務的下一個回合送達。",
            ),
            Outcome::TurnEnded if scoped => (
                "The turn ended. The message is queued for the next turn of this task. A failed turn may already have read it.",
                "回合已結束。訊息已排入這件任務的下一個回合。失敗的回合可能已讀取訊息。",
            ),
            Outcome::Queued => (
                "Will be delivered when this turn ends.",
                "這個回合結束後送達。",
            ),
            Outcome::NextTurn => (
                "Queued to be read at the next turn.",
                "已排入佇列，將在下一個回合讀取。",
            ),
            Outcome::Idle => (
                "No turn is running: will be delivered when the next turn starts.",
                "目前沒有回合在進行：下一個回合開始時送達。",
            ),
            Outcome::TurnEnded => (
                "The turn ended. The message is queued for the next turn. A failed turn may already have read it.",
                "回合已結束。訊息已排入下一個回合。失敗的回合可能已讀取訊息。",
            ),
        };
        if !scoped {
            return (english.to_string(), chinese.to_string());
        }
        let mut english = english.to_string();
        let mut chinese = chinese.to_string();
        if reopened {
            english = format!("The task was reopened. {english}");
            chinese = format!("任務已重新開啟。{chinese}");
        }
        english.push_str(" The task will not be merged before it is read.");
        chinese.push_str("任務在被讀取前不會合併。");
        (english, chinese)
    }
}

// Read the announcement first and the message second. A turn can inject
// the sentence and clear its announcement before the sender gets here.
fn observed(row: Option<&StoredRecord>, otherwise: Option<Outcome>) -> Option<Outcome> {
    let field = |key: &str| row.and_then(|row| row.fields.get(key));
    match field("delivery_state") {
        Some(JsonValue::String(state)) if matches!(state.as_str(), "INJECTED" | "ACKNOWLEDGED") => {
            Some(Outcome::Steered)
        }
        Some(JsonValue::String(state)) if state == "QUEUED" && field(NOT_TAKEN).is_some() => {
            Some(Outcome::Queued)
        }
        _ => otherwise,
    }
}

fn initial_outcome(
    steering: bool,
    turn: Option<&str>,
    row: Option<&StoredRecord>,
) -> Option<Outcome> {
    if !steering {
        return Some(Outcome::NextTurn);
    }
    observed(row, turn.is_none().then_some(Outcome::Idle))
}

fn seen(store: &dyn StorePort, message: &str, agent: &str, turn: &str) -> Option<Outcome> {
    let ended = running_turn(store, agent).as_deref() != Some(turn);
    let row = store.get("messages", message).ok().flatten();
    observed(row.as_ref(), ended.then_some(Outcome::TurnEnded))
}

pub(super) fn run(
    args: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let flags = Flags::parse_declared(
        args.get(1..).unwrap_or_default(),
        wefton_feature_ports::commands::flags::MESSAGE_SEND,
    )?;
    let [_, agent, words @ ..] = flags.words.as_slice() else {
        return Err(usage(
            "usage: wefton message send <agent> <text> --actor <actor> / 用法：wefton message send <代理> <文字> --actor <操作者>",
        ));
    };
    let text = words.join(" ");
    check_text(&text)?;
    let actor = flags.actor(context)?;
    let project = flags.project_required(context)?;
    let wait = match flags.value("wait") {
        Some(value) => value
            .parse::<u64>()
            .map_err(|_| usage("--wait needs seconds / --wait 需要秒數"))?,
        None => DEFAULT_WAIT_SECONDS,
    };
    let task = flags.value("task");
    let wait = Duration::from_secs(wait);
    if Instant::now().checked_add(wait).is_none() {
        return Err(usage("--wait is too large / --wait 秒數過大"));
    }
    let sent = with_services(context, Some(&project), |set, handles| {
        let agents = agents_of(handles)?;
        // One word for one thing: the guide's seat name counts as the actor.
        let actor = canonical_actor(agents.as_ref(), &actor, Some(&project));
        let missing = || {
            refused(
                "agent_not_found",
                format!("agent not found: {agent} / 找不到代理：{agent}"),
            )
        };
        let recipient = agents
            .resolve_agent_id(agent, Some(&project))
            .map_err(|_| missing())?;
        let (state, _) = inputs_of(set)?;
        let global_reads = state.state.store().hold_read_connection();
        let recipient_store = state.state.project_store(&project)?;
        let project_reads = recipient_store.hold_read_connection();
        // A reference that resolves to nothing comes back as written.
        if field(recipient_store, "agents", &recipient, "projectId")
            != Some(JsonValue::String(project.clone()))
        {
            return Err(missing());
        }
        let (leadership, clock) = leadership_of(set)?;
        let leader = wefton_agents::leadership::current_leader_of(
        &leadership,
        &project,
        true,
        false,
        clock.now(),
    )?
    .map(|leader| leader.leader_id)
    .ok_or_else(|| {
        refused(
            "refused",
            "refused: the project has no leader; run `wefton leader acquire --agent <id>` first / 已拒絕：專案沒有負責人；請先執行 `wefton leader acquire --agent <id>`".into(),
        )
    })?;
        // Only the person at the keyboard or the leader speaks with the leader's voice.
        let allowed = wefton_policy_rules::lead::may_lead(&wefton_policy_rules::lead::LeadProof {
            actor: &actor,
            leader_id: Some(leader.as_str()),
        });
        if !allowed {
            return Err(refused(
            "refused",
            "refused: only the leader or a person may send this / 已拒絕：只有負責人或本人可以傳送".into(),
        ));
        }
        if recipient == leader {
            return Err(refused(
                "refused",
                "refused: the leader does not send to itself / 已拒絕：負責人不能傳給自己".into(),
            ));
        }
        // The leader speaks to a reviewer like a person; sending is
        // withdrawn with message.withdraw.
        let role = field(
            state.state.project_store(&project)?,
            "agents",
            &recipient,
            "role",
        );
        let top = wefton_policy_rules::lead::may_lead(&wefton_policy_rules::lead::LeadProof {
            actor: &actor,
            leader_id: Some(leader.as_str()),
        });
        if matches!(&role, Some(JsonValue::String(role)) if role.eq_ignore_ascii_case("reviewer"))
            && !top
        {
            return Err(refused(
            "refused",
            "refused: only the leader or a person may send to a reviewer / 已拒絕：只有負責人或本人可以傳話給審查者"
                .into(),
        ));
        }
        let stated_dir =
            (context.data_source == "flag").then(|| context.data_dir.to_string_lossy());
        let store = state.state.project_store(&project)?;
        let task_row = match task {
            Some(id) => store.get("tasks", id)?,
            None => None,
        };
        let review_role = matches!(&role, Some(JsonValue::String(role)) if role.eq_ignore_ascii_case("reviewer") || role.eq_ignore_ascii_case("dispatcher"));
        if let (Some(task), Some(row)) = (task, task_row.as_ref())
            && !review_role
            && let Some(JsonValue::String(holder)) = row.fields.get("assignee")
            && holder != &recipient
        {
            return Err(not_the_holder(&Held {
                task,
                recipient: &recipient,
                holder,
                text: &text,
                project: &project,
                actor: &actor,
                data_dir: stated_dir.as_deref(),
            }));
        }
        let limits = handles.effective_project_limits(&project)?;
        let steering = wefton_policy_rules::policy_limits::steering_enabled(&limits);
        let turn = running_turn(store, &recipient);
        drop((project_reads, global_reads));
        let mut body = std::collections::BTreeMap::from([
            ("kind".to_owned(), JsonValue::String(STEER_KIND.into())),
            ("text".to_owned(), JsonValue::String(text)),
        ]);
        if !steering {
            body.insert(NEXT_TURN.into(), JsonValue::Bool(true));
        }
        // A word for the holder of a REPORTED task reopens it inside
        // the send transaction below, in one commit with the message;
        // the stored row says whether this send reopened.
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos());
        let sent_envelope = handles.send(&EnvelopeInput {
            project_id: project.clone(),
            from: leader.clone(),
            to: recipient.clone(),
            message_type: MessageType::Info,
            body,
            idempotency_key: format!("send-{}-{stamp}", std::process::id()),
            task_id: task.map(str::to_string),
            thread_id: None,
            correlation_id: None,
            priority: None,
            response_required: Some(false),
            message_id: None,
            context_policy: Some(ContextPolicy::Continue),
        });
        let envelope = match sent_envelope {
            Ok(envelope) => envelope,
            Err(error) => return Err(error),
        };
        let turn = turn.filter(|id| {
            task.is_none_or(|task| {
                let Ok(Some(agent)) = store.get("agents", &recipient) else {
                    return false;
                };
                if agent.fields.get(RUNNING_TURN) != Some(&JsonValue::String(id.clone())) {
                    return false;
                }
                let Some(JsonValue::String(message)) = agent.fields.get(RUNNING_TURN_MESSAGE)
                else {
                    return false;
                };
                field(store, "messages", message, "task_id").as_ref()
                    == Some(&JsonValue::String(task.into()))
            })
        });
        // What the command promises comes from the stored row, not the
        // flags: the merge wait only when the message really holds the
        // task, the reopen only when this send reopened it.
        let stored = store.get("messages", &envelope.message_id)?;
        let stamped = |key: &str| {
            stored
                .as_ref()
                .and_then(|row| row.fields.get(key))
                .is_some_and(
                    |value| matches!(value, JsonValue::String(id) if !id.trim().is_empty()),
                )
        };
        let scoped = stamped(FOR_WORK_OF);
        let reopened = stamped(REOPENED_TASK);
        // No followup is queued: the word itself starts the worker's
        // next turn in the same conversation, carrying every waiting
        // word, and the worker reports again.
        let initial = initial_outcome(steering, turn.as_deref(), stored.as_ref());
        Ok((
            envelope.message_id,
            recipient,
            turn,
            initial,
            scoped,
            reopened,
        ))
    })?;
    let (message, recipient, turn, initial, scoped, reopened) = sent;

    let outcome = match (turn, initial) {
        (_, Some(outcome)) => outcome,
        (None, None) => Outcome::Idle,
        (Some(turn), None) => {
            let started = Instant::now();
            loop {
                let found = with_services(context, Some(&project), |set, _| {
                    let (state, _) = inputs_of(set)?;
                    Ok(seen(
                        state.state.project_store(&project)?,
                        &message,
                        &recipient,
                        &turn,
                    ))
                })?;
                if let Some(found) = found {
                    break found;
                }
                // Not confirmed in time is queued, never steered.
                if started.elapsed() >= wait {
                    break Outcome::Queued;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }
    };
    let (english, chinese) = outcome.words(scoped, reopened);
    if flags.has("json") {
        writeln!(
            out,
            "{}",
            serde_json::json!({"ok": true, "outcome": outcome.code(), "text": english, "textZhTw": chinese, "messageId": message, "agent": recipient, "reopened": reopened})
        )
    } else {
        writeln!(out, "{} ({message})", pick(&english, &chinese))
    }
    .map_err(io_failure)?;
    Ok(ExitCode::Success)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleared_announcement_does_not_hide_delivery() {
        for state in ["INJECTED", "ACKNOWLEDGED", "QUEUED"] {
            let row = StoredRecord {
                id: "message".into(),
                version: 1,
                fields: [("delivery_state".into(), JsonValue::String(state.into()))].into(),
            };
            assert_eq!(
                initial_outcome(true, None, Some(&row)),
                Some(if state == "QUEUED" {
                    Outcome::Idle
                } else {
                    Outcome::Steered
                })
            );
            assert_eq!(
                initial_outcome(false, None, Some(&row)),
                Some(Outcome::NextTurn)
            );
            for fallback in [None, Some(Outcome::TurnEnded)] {
                assert_eq!(
                    observed(Some(&row), fallback),
                    if state == "QUEUED" {
                        fallback
                    } else {
                        Some(Outcome::Steered)
                    }
                );
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn quote_holder_recovery_command_round_trips() {
        let held = Held {
            task: "-task",
            recipient: "recipient",
            holder: "-holder",
            text: "a;b 'quoted' $(x)",
            project: "project name",
            actor: "human:operator",
            data_dir: Some("/tmp/data name"),
        };
        let error = not_the_holder(&held);
        let command = error
            .message
            .split("Run: `")
            .nth(1)
            .unwrap()
            .split('`')
            .next()
            .unwrap();
        let output = std::process::Command::new("sh")
            .args(["-c", &format!("printf '%s\\n' {command}")])
            .output()
            .unwrap();
        assert!(output.status.success());
        let text = String::from_utf8(output.stdout).unwrap();
        assert_eq!(
            text.lines().collect::<Vec<_>>(),
            vec![
                "wefton",
                "message",
                "send",
                "--task=-task",
                "--project",
                "project name",
                "--actor",
                "human:operator",
                "--data-dir",
                "/tmp/data name",
                "--",
                "-holder",
                "a;b 'quoted' $(x)"
            ]
        );
    }

    #[test]
    fn long_and_control_text_is_refused() {
        check_text("please also add a test\n\tthanks").unwrap();
        for bad in ["\u{1b}[2J", "a\0b", &"x".repeat(MAX_TEXT_BYTES + 1), "  "] {
            assert!(check_text(bad).is_err(), "{:?}", &bad[..bad.len().min(20)]);
        }
    }
}

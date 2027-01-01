//! Intent first: before anything is done with the answer of a finished turn,
//! one small record holds it, with what the writer held when the turn began.
//! Report, verdict and continuation are made from that record, and the record
//! goes last: after a death or a busy store the next runner round goes on from
//! it. When the store will not even take the record, it is a file in the data
//! folder that the runner takes in.

#[cfg(test)]
use super::tests::{assert_first_notice, with_notice_host};
use super::*;
use wefton_contracts::turn_contract::{TurnDeadline, TurnRequest, TurnTimeouts};
use wefton_foundation::core_error::JsonNumber;
use wefton_state_ports::filesystem::FilesystemBoundary;
use wefton_state_ports::store::{InsertRecord, StorePort, StoredRecord};

pub(in crate::session_command) const COLLECTION: &str = "turn-intents";
const FOLDER: &str = "pending-turns";
const FILE: &str = "intent.json";
/// A JSON control byte can occupy six bytes. Leave room for escaping
/// the saved answer and the intent's metadata in the fallback file.
const FILE_MAX_BYTES: usize =
    6 * wefton_feature_ports::messages::reply_evidence::MAX_BYTES + 1024 * 1024;
/// Pauses between the tries of a store call that keeps failing.
const PAUSES_MS: [u64; 3] = [250, 1_000, 3_000];
/// How many kept tries pass before the leader hears it once and the intent rests.
const TRIES_BEFORE_TELL: u64 = 5;
/// The same for a verdict: a task and its worker wait for it.
const VERDICT_TRIES_BEFORE_TELL: u64 = 3;
/// How long a told intent rests between sweeps.
const REST_MS: u64 = 60 * 60 * 1_000;
/// A record this young still belongs to the process that wrote it.
const OWNED_MS: u64 = 30_000;

fn tries_before_tell(role: &str) -> u64 {
    if role == "reviewer" {
        VERDICT_TRIES_BEFORE_TELL
    } else {
        TRIES_BEFORE_TELL
    }
}

/// What the leader reads about a result that waits. A verdict's notice asks
/// for nothing, so it carries the error's own words beside the code.
fn told_reason(role: &str, err: &WeftonError) -> String {
    let code = stable_reason(err);
    if role != "reviewer" {
        return code;
    }
    let words = wefton_contracts::outside_text::OutsideText::new(&err.message).plain_for_person(
        &wefton_foundation::redact::held_value_registry(),
        wefton_contracts::outside_text::PersonStyle::OneLine,
        300,
    );
    format!("{code}: {words}")
}

/// Repeats a store call the host cannot do without on any error.
pub(super) fn retried<T>(
    coordinator: &SessionCoordinator,
    mut call: impl FnMut() -> Result<T, WeftonError>,
) -> Result<T, WeftonError> {
    let mut last = call();
    for pause in PAUSES_MS {
        if last.is_ok() {
            break;
        }
        coordinator._clock.sleep(pause);
        last = call();
    }
    last
}

/// The assignment and report count of one task when a turn began.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Holding {
    pub epoch: u64,
    pub revision: u64,
}

/// Tasks by id, with the assignment and report count they were seen at.
pub(crate) type Holdings = std::collections::BTreeMap<String, Holding>;

/// What a turn saw of its writer's assignments. No clock takes part: an
/// assignment the turn never saw is not its answer's.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Held {
    /// As it began.
    pub mine: Holdings,
    /// As the accepted sentences named them.
    pub handed: Holdings,
    /// The start snapshot contains the first 512 open assignments only.
    pub truncated: bool,
}

impl Held {
    /// The task as this turn has it at the assignment `epoch`: from a sentence
    /// or from its start. A sentence that waited since an older assignment
    /// takes nothing away from what the turn began with.
    fn at(&self, id: &str, epoch: u64) -> Option<&Holding> {
        [self.handed.get(id), self.mine.get(id)]
            .into_iter()
            .flatten()
            .find(|seen| seen.epoch == epoch)
    }
}

fn count(fields: &std::collections::BTreeMap<String, JsonValue>, name: &str) -> u64 {
    match fields.get(name) {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => *value,
        Some(JsonValue::Number(JsonNumber::Signed(value))) => u64::try_from(*value).unwrap_or(0),
        _ => 0,
    }
}

/// The writer's tasks as they are now.
pub(crate) fn holdings(
    store: &dyn StorePort,
    agent: &str,
) -> Result<(Holdings, bool), WeftonError> {
    let (rows, truncated) = store.open_tasks_for_agent(agent, 512)?;
    Ok((
        rows.into_iter()
            .map(|task| {
                let holding = Holding {
                    epoch: count(&task.fields, "ownerEpoch"),
                    revision: count(&task.fields, "reportRevision"),
                };
                (task.id, holding)
            })
            .collect(),
        truncated,
    ))
}

/// What the writer holds as its turn begins: the tasks it is assigned to, and
/// the task of the message that wakes it with the assignment that message was
/// made for.
pub(crate) fn held_at_start(
    coordinator: &SessionCoordinator,
    project: &str,
    agent: &str,
    message_id: &str,
) -> Result<Held, WeftonError> {
    retried(coordinator, || {
        let store = coordinator._store.project_store(project)?;
        let (mine, truncated) = holdings(store, agent)?;
        let mut held = Held {
            mine,
            truncated,
            ..Held::default()
        };
        let message = match message_id {
            "" => None,
            id => store.get("messages", id)?,
        };
        if let Some(task_id) = message
            .as_ref()
            .and_then(|row| text(&row.fields, "task_id"))
        {
            // Keep the task that woke this turn inside the bounded snapshot,
            // even when it was beyond the indexed page. This is one keyed
            // read, and only an open assignment in this project can enter it.
            if held.truncated
                && !held.mine.contains_key(task_id)
                && let Some(task) = store.get("tasks", task_id)?
                && text(&task.fields, "projectId") == Some(project)
                && text(&task.fields, "assignee") == Some(agent)
                && wefton_state_ports::reminders::task_open(&task.fields)
            {
                if held.mine.len() >= 512 {
                    held.mine.pop_last();
                }
                held.mine.insert(
                    task_id.to_owned(),
                    Holding {
                        epoch: count(&task.fields, "ownerEpoch"),
                        revision: count(&task.fields, "reportRevision"),
                    },
                );
            }
            if let Some(holding) = held.mine.get_mut(task_id) {
                let turn = bare_turn(coordinator, project, agent, message_id, "")?;
                // A message that states no generation leaves the one the task
                // has; a stated 0 is a generation like any other.
                if let Some(made_for) = super::report_epoch(coordinator, &turn, task_id)? {
                    holding.epoch = made_for;
                }
            }
        }
        Ok(held)
    })
}

/// The turn as far as registering its result reads it.
fn bare_turn(
    coordinator: &SessionCoordinator,
    project: &str,
    agent: &str,
    message_id: &str,
    turn_id: &str,
) -> Result<TurnRequest, WeftonError> {
    let expires_at = coordinator
        ._clock
        .deadline_after(std::time::Duration::ZERO)
        .ok_or_else(|| WeftonError {
            code: ErrorCode::Unsupported,
            message: "clock deadline unavailable".into(),
            details: Default::default(),
        })?;
    Ok(TurnRequest {
        project_id: project.into(),
        agent_id: agent.into(),
        message_id: message_id.into(),
        turn_id: turn_id.into(),
        runtime_session_id: String::new(),
        context_policy: wefton_contracts::proto_vocab::ContextPolicy::Continue,
        effort: None,
        text: String::new(),
        prompt_member_ids: Vec::new(),
        timeouts: TurnTimeouts {
            first_event_ms: 0,
            idle_ms: 0,
            tool_ms: 0,
            total_ms: 0,
        },
        deadline: TurnDeadline {
            expires_at,
            cleanup_budget: std::time::Duration::ZERO,
        },
        cancellation_ref: String::new(),
    })
}

/// One finished turn still to be acted on.
#[derive(Debug, Clone)]
pub(crate) struct Intent {
    pub project_id: String,
    pub agent_id: String,
    /// `worker`, `researcher` or `reviewer`.
    pub role: String,
    pub message_id: String,
    pub turn_id: String,
    /// The runtime session the turn ran in: recovery settles a kept reply
    /// under the same identity instead of starting a new turn for it.
    pub session_id: String,
    /// The stored end mark beside the text: only `false` reads as a final
    /// answer; a row without the mark counts as early.
    pub early: bool,
    pub reply: String,
    /// Why there is no answer; empty when there is one.
    pub unanswered: String,
    pub can_continue: bool,
    pub stopped: bool,
    pub processes: Vec<String>,
    pub held: Held,
}

impl Intent {
    /// The record of one finished turn, `None` where nothing follows from it.
    pub(crate) fn of(
        coordinator: &SessionCoordinator,
        agent: &JsonValue,
        turn: &TurnRequest,
        result: &TurnResult,
        processes: &[String],
        no_review_work: bool,
        held: Held,
    ) -> Option<Self> {
        let has_answer = result
            .reply
            .as_deref()
            .is_some_and(|reply| !reply.trim().is_empty());
        let completed = wefton_contracts::turn_text::turn_ended_final(result);
        let role = match agent {
            JsonValue::Object(agent) => text(agent, "role"),
            _ => None,
        };
        let role = match role {
            Some("worker" | "engineer") => "worker",
            Some("researcher") => "researcher",
            Some("reviewer") => "reviewer",
            _ if has_answer || !completed => "other",
            _ => return None,
        };
        let unanswered = if role == "reviewer" && no_review_work {
            super::super::turn_limit::unanswered_review_limit(result)
        } else {
            None
        }
        .or_else(|| super::continuation::unanswered(result));
        let stopped =
            result.cleanup == wefton_contracts::turn_contract::CleanupStatus::VerifiedStopped;
        Some(Self {
            project_id: turn.project_id.clone(),
            agent_id: turn.agent_id.clone(),
            role: role.into(),
            message_id: turn.message_id.clone(),
            turn_id: turn.turn_id.clone(),
            session_id: turn.runtime_session_id.clone(),
            early: !completed,
            reply: wefton_foundation::redact::scrub_secrets(
                result.reply.as_deref().unwrap_or_default(),
                coordinator._held.as_ref(),
            ),
            unanswered: unanswered.unwrap_or_default().into(),
            // A vendor program can leave processes that the end of the run
            // stops: the turn then says "unconfirmed" although it ended
            // well, and the asked turn is started only after that stop.
            can_continue: result.ok || stopped,
            stopped,
            processes: processes.to_vec(),
            held,
        })
    }

    pub(in crate::session_command) fn fields(
        &self,
        at_ms: u64,
    ) -> std::collections::BTreeMap<String, JsonValue> {
        let string = |value: &str| JsonValue::String(value.into());
        let number = |value: u64| JsonValue::Number(JsonNumber::Unsigned(value));
        [
            ("projectId", string(&self.project_id)),
            ("agentId", string(&self.agent_id)),
            ("role", string(&self.role)),
            ("messageId", string(&self.message_id)),
            ("turnId", string(&self.turn_id)),
            ("sessionId", string(&self.session_id)),
            ("early", JsonValue::Bool(self.early)),
            ("reply", string(&self.reply)),
            ("unanswered", string(&self.unanswered)),
            ("canContinue", JsonValue::Bool(self.can_continue)),
            ("stopped", JsonValue::Bool(self.stopped)),
            (
                "processes",
                JsonValue::Array(self.processes.iter().map(|name| string(name)).collect()),
            ),
            ("held", lines(&self.held.mine)),
            ("handed", lines(&self.held.handed)),
            ("atMs", number(at_ms)),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect()
    }

    pub(in crate::session_command) fn read(row: &StoredRecord) -> Option<Self> {
        let owned = |name: &str| text(&row.fields, name).map(str::to_string);
        let flag = |name: &str| row.fields.get(name) == Some(&JsonValue::Bool(true));
        let list = |name: &str| -> Vec<String> {
            match row.fields.get(name) {
                Some(JsonValue::Array(items)) => items
                    .iter()
                    .filter_map(|item| match item {
                        JsonValue::String(item) => Some(item.clone()),
                        _ => None,
                    })
                    .collect(),
                _ => Vec::new(),
            }
        };
        let holdings = |name: &str| -> Holdings {
            list(name)
                .iter()
                .filter_map(|line| {
                    let mut parts = line.split(' ');
                    Some((
                        parts.next()?.to_string(),
                        Holding {
                            epoch: parts.next()?.parse().ok()?,
                            revision: parts.next()?.parse().ok()?,
                        },
                    ))
                })
                .collect()
        };
        Some(Self {
            project_id: owned("projectId")?,
            agent_id: owned("agentId")?,
            role: owned("role")?,
            message_id: owned("messageId")?,
            turn_id: owned("turnId")?,
            session_id: owned("sessionId")?,
            // A row without the mark counts as early.
            early: row.fields.get("early") != Some(&JsonValue::Bool(false)),
            reply: owned("reply").unwrap_or_default(),
            unanswered: owned("unanswered").unwrap_or_default(),
            can_continue: flag("canContinue"),
            stopped: flag("stopped"),
            processes: list("processes"),
            held: Held {
                mine: holdings("held"),
                handed: holdings("handed"),
                truncated: false,
            },
        })
    }

    pub(in crate::session_command) fn turn(
        &self,
        coordinator: &SessionCoordinator,
    ) -> Result<TurnRequest, WeftonError> {
        let mut turn = bare_turn(
            coordinator,
            &self.project_id,
            &self.agent_id,
            &self.message_id,
            &self.turn_id,
        )?;
        turn.runtime_session_id.clone_from(&self.session_id);
        Ok(turn)
    }

    /// What the turn said, typed by the stored mark.
    pub(in crate::session_command) fn text(&self) -> wefton_contracts::turn_text::TurnText {
        wefton_contracts::turn_text::TurnText::from_stored(self.reply.clone(), Some(self.early))
    }
}

fn lines(holdings: &Holdings) -> JsonValue {
    JsonValue::Array(
        holdings
            .iter()
            .map(|(task, holding)| {
                JsonValue::String(format!("{task} {} {}", holding.epoch, holding.revision))
            })
            .collect(),
    )
}

/// The tasks a sentence names, each with the generation stamped on it and the
/// report count of now.
pub(crate) fn named_by(store: &dyn StorePort, message_id: &str) -> Result<Holdings, WeftonError> {
    let mut named = Holdings::new();
    let Some(message) = store.get("messages", message_id)? else {
        return Ok(named);
    };
    let Some(JsonValue::Object(stamped)) = message
        .fields
        .get(wefton_messages::task_message::NAMED_GENERATIONS)
    else {
        return Ok(named);
    };
    for id in stamped.keys() {
        if let Some(task) = store.get("tasks", id)? {
            let revision = count(&task.fields, "reportRevision");
            let epoch = count(stamped, id);
            named.insert(id.clone(), Holding { epoch, revision });
        }
    }
    Ok(named)
}

fn now_ms(coordinator: &SessionCoordinator) -> u64 {
    super::super::stall_dispatch::epoch_ms(coordinator._clock.now())
}

fn store<'a>(
    coordinator: &'a SessionCoordinator,
    project: &str,
) -> Result<&'a dyn StorePort, WeftonError> {
    coordinator._store.project_store(project)
}

fn open_fields(intent: &Intent) -> std::collections::BTreeMap<String, JsonValue> {
    std::collections::BTreeMap::from([
        (
            "messageId".into(),
            JsonValue::String(intent.message_id.clone()),
        ),
        ("turnId".into(), JsonValue::String(intent.turn_id.clone())),
    ])
}

fn insert(
    coordinator: &SessionCoordinator,
    intent: &Intent,
    at_ms: u64,
) -> Result<(), WeftonError> {
    use wefton_state_ports::store::open_index;
    let store = store(coordinator, &intent.project_id)?;
    if store.get(COLLECTION, &intent.turn_id)?.is_some() {
        // Kept already: its open row committed with it, or the walk
        // files it for an old row. No write.
        return Ok(());
    }
    let row = InsertRecord {
        id: intent.turn_id.clone(),
        fields: intent.fields(at_ms),
    };
    // The intent and its open row commit as one, so recovery finds it
    // by the message whatever the order of ids. A lost race converges
    // on the re-read, like the plain insert before it.
    match open_index::commit_row_with_open(
        store,
        COLLECTION,
        &row,
        open_index::KIND_TURN_INTENT,
        &intent.message_id,
        &intent.turn_id,
        open_fields(intent),
    ) {
        Ok(_) => Ok(()),
        Err(_) if store.get(COLLECTION, &intent.turn_id)?.is_some() => Ok(()),
        Err(error) => Err(error),
    }
}

/// Writes the record; into a file where the store will not take it.
pub(crate) fn keep(coordinator: &SessionCoordinator, intent: &Intent) {
    let at_ms = now_ms(coordinator);
    let Err(error) = retried(coordinator, || insert(coordinator, intent, at_ms)) else {
        return;
    };
    if let Err(second) = write_file(coordinator, intent, at_ms) {
        wefton_foundation::eprintln_clean!(
            "turn_result_not_kept: {}; {} / 回合結果無法保存",
            stable_reason(&error),
            stable_reason(&second)
        );
    }
}

fn folder(
    coordinator: &SessionCoordinator,
    relative: &Path,
) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
    let fs = coordinator._store.filesystem();
    let root = super::boundary(fs, &coordinator._data_dir)?;
    super::ensure_dir(root.as_ref(), relative)?;
    super::boundary(fs, &coordinator._data_dir.join(relative))
}

fn write_file(
    coordinator: &SessionCoordinator,
    intent: &Intent,
    at_ms: u64,
) -> Result<(), WeftonError> {
    if !plain_id(&intent.turn_id) {
        return Err(bad_id());
    }
    folder(coordinator, Path::new(FOLDER))?;
    let turn = folder(coordinator, &Path::new(FOLDER).join(&intent.turn_id))?;
    let fields = intent
        .fields(at_ms)
        .into_iter()
        .map(|(key, value)| (key, to_json(&value)))
        .collect::<serde_json::Map<_, _>>();
    let bytes = serde_json::Value::Object(fields).to_string();
    if turn.stat(Path::new(FILE))?.is_some() {
        return Ok(());
    }
    let temp = format!(".{FILE}.tmp");
    let mut file = turn.create_file(Path::new(&temp), bytes.as_bytes(), 0o600)?;
    file.sync()?;
    let mut destination = turn.new_child_destination(Path::new(FILE))?;
    file.rename(destination.as_mut())?;
    file.sync()
}

fn to_json(value: &JsonValue) -> serde_json::Value {
    match value {
        JsonValue::String(value) => value.clone().into(),
        JsonValue::Bool(value) => (*value).into(),
        JsonValue::Number(JsonNumber::Unsigned(value)) => (*value).into(),
        JsonValue::Array(items) => items.iter().map(to_json).collect::<Vec<_>>().into(),
        _ => serde_json::Value::Null,
    }
}

fn from_json(value: &serde_json::Value) -> JsonValue {
    match value {
        serde_json::Value::String(value) => JsonValue::String(value.clone()),
        serde_json::Value::Bool(value) => JsonValue::Bool(*value),
        serde_json::Value::Number(value) => value.as_u64().map_or(JsonValue::Null, |value| {
            JsonValue::Number(JsonNumber::Unsigned(value))
        }),
        serde_json::Value::Array(items) => JsonValue::Array(items.iter().map(from_json).collect()),
        _ => JsonValue::Null,
    }
}

fn read_pending(
    fs: &dyn FilesystemPort,
    waiting_path: &Path,
    turn_id: &str,
) -> Result<Option<(Vec<u8>, wefton_state_ports::filesystem::EntryIdentity)>, WeftonError> {
    let turn = match super::boundary(fs, &waiting_path.join(turn_id)) {
        Ok(turn) => turn,
        Err(error) if error.code == ErrorCode::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let identity = turn.identity();
    Ok(
        pending_read_result(turn.read_bounded(Path::new(FILE), FILE_MAX_BYTES))?
            .map(|bytes| (bytes, identity)),
    )
}

fn pending_read_result(read: Result<Vec<u8>, WeftonError>) -> Result<Option<Vec<u8>>, WeftonError> {
    match read {
        Ok(bytes) => Ok(Some(bytes)),
        // A crash before the final rename can leave only the directory.
        Err(error) if error.code == ErrorCode::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Moves the records that wait as files into the store.
fn take_files_in_with(
    coordinator: &SessionCoordinator,
    project: &str,
    mut notice: impl FnMut(&str, &WeftonError),
) -> Result<(), WeftonError> {
    let fs = coordinator._store.filesystem();
    let root = super::boundary(fs, &coordinator._data_dir)?;
    if root.stat(Path::new(FOLDER))?.is_none() {
        return Ok(());
    }
    let waiting_path = coordinator._data_dir.join(FOLDER);
    let waiting = super::boundary(fs, &waiting_path)?;
    for entry in waiting.list_entries_bounded(Path::new(""), 100_000, 16 * 1024 * 1024)? {
        let Some(turn_id) = entry.name.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !plain_id(turn_id) {
            continue;
        }
        let (bytes, identity) = match read_pending(fs, &waiting_path, turn_id) {
            Ok(value) => {
                if let Ok(mut reported) = coordinator.pending_read_notices.lock() {
                    reported.remove(turn_id);
                }
                let Some(record) = value else { continue };
                record
            }
            Err(error) => {
                let first = coordinator
                    .pending_read_notices
                    .lock()
                    .map_or(true, |mut reported| {
                        if reported.len() >= 100_000 && !reported.contains(turn_id) {
                            return true;
                        }
                        reported.insert(turn_id.to_owned())
                    });
                if first {
                    notice(turn_id, &error);
                }
                continue;
            }
        };
        if bytes.len() > FILE_MAX_BYTES {
            continue;
        }
        let Ok(serde_json::Value::Object(map)) = serde_json::from_slice(&bytes) else {
            continue;
        };
        let row = StoredRecord {
            id: turn_id.into(),
            version: 1,
            fields: map
                .iter()
                .map(|(key, value)| (key.clone(), from_json(value)))
                .collect(),
        };
        // A file that does not name its own turn is not one of ours.
        let Some(intent) = Intent::read(&row).filter(|intent| intent.turn_id == turn_id) else {
            continue;
        };
        if intent.project_id != project {
            continue;
        }
        insert(coordinator, &intent, count(&row.fields, "atMs"))?;
        waiting.remove_tree_expect(Path::new(turn_id), &identity)?;
    }
    Ok(())
}

fn delete_if_present(s: &dyn StorePort, col: &str, id: &str) -> Result<(), WeftonError> {
    if s.get(col, id)?.is_none() {
        return Ok(());
    }
    match s.delete(col, id, None) {
        Err(e) if s.get(col, id)?.is_some() => Err(e),
        _ => Ok(()),
    }
}

pub(in crate::session_command) fn remove(
    coordinator: &SessionCoordinator,
    project: &str,
    turn_id: &str,
) {
    // The open row is keyed by message, so read it before the intent
    // goes; without it the row orphans and heals on the next read.
    let message = retried(coordinator, || {
        let row = store(coordinator, project)?.get(COLLECTION, turn_id)?;
        Ok(row.and_then(|row| match row.fields.get("messageId") {
            Some(JsonValue::String(message)) => Some(message.clone()),
            _ => None,
        }))
    })
    .unwrap_or(None);
    let r = retried(coordinator, || {
        delete_if_present(store(coordinator, project)?, COLLECTION, turn_id)
    })
    .and_then(|()| {
        retried(coordinator, || {
            delete_if_present(store(coordinator, project)?, super::FILED, turn_id)
        })
    })
    .and_then(|()| {
        // After the intent is gone: a crash before this leaves a
        // dangling open row, which readers skip and heal.
        let Some(message) = &message else {
            return Ok(());
        };
        retried(coordinator, || {
            use wefton_state_ports::store::open_index;
            open_index::remove_open_by_id(
                store(coordinator, project)?,
                &open_index::open_id(open_index::KIND_TURN_INTENT, message, turn_id),
            )
        })
    });
    if let Ok(mut started) = coordinator.intent_started.lock()
        && let Some(project_set) = started.get_mut(project)
    {
        project_set.remove(turn_id);
        if project_set.is_empty() {
            started.remove(project);
        }
    }
    if let Err(e) = r {
        wefton_foundation::eprintln_clean!("turn_record_kept: {}", stable_reason(&e));
    }
}

/// A turn whose result must not be used.
pub(crate) fn discard(coordinator: &SessionCoordinator, intent: &Intent) {
    remove(coordinator, &intent.project_id, &intent.turn_id);
    let fs = coordinator._store.filesystem();
    let waiting = coordinator._data_dir.join(FOLDER);
    if let Ok(waiting) = super::boundary(fs, &waiting)
        && matches!(waiting.stat(Path::new(&intent.turn_id)), Ok(Some(_)))
        && let Err(error) = waiting.remove_tree(Path::new(&intent.turn_id))
    {
        wefton_foundation::eprintln_clean!("turn_record_kept: {}", stable_reason(&error));
    }
}

/// Counts one kept try and notes why it waits; once the leader is due, rests for one hour.
fn note_try(
    c: &SessionCoordinator,
    project: &str,
    turn_id: &str,
    err: &WeftonError,
) -> (u64, bool) {
    let (reason, now, mut tries, mut told) = (stable_reason(err), now_ms(c), 0, false);
    let r = store(c, project).and_then(|s| {
        s.update(COLLECTION, turn_id, None, &mut |row| {
            tries = count(&row.fields, "tries").saturating_add(1);
            told = row.fields.get("told") == Some(&JsonValue::Bool(true));
            row.fields.insert(
                "tries".into(),
                JsonValue::Number(JsonNumber::Unsigned(tries)),
            );
            row.fields
                .insert("lastError".into(), JsonValue::String(reason.clone()));
            let role = text(&row.fields, "role").unwrap_or_default().to_string();
            row.fields.insert(
                "lastErrorText".into(),
                JsonValue::String(told_reason(&role, err)),
            );
            let early = row.fields.get("early") == Some(&JsonValue::Bool(true));
            if early || tries >= tries_before_tell(&role) {
                let pause = if early {
                    (5_000u64 << tries.saturating_sub(1).min(10)).min(REST_MS)
                } else {
                    REST_MS
                };
                row.fields.insert(
                    "rests".into(),
                    JsonValue::Number(JsonNumber::Unsigned(now.saturating_add(pause))),
                );
            }
            Ok(None)
        })
    });
    if let Err(e) = r {
        wefton_foundation::eprintln_clean!("turn_try_uncounted: {}", stable_reason(&e));
        return (0, false);
    }
    (tries, told)
}

/// Marks `told` ONLY after the notice succeeded.
fn mark_told(c: &SessionCoordinator, project: &str, turn_id: &str) {
    let r = store(c, project).and_then(|s| {
        s.update(COLLECTION, turn_id, None, &mut |row| {
            row.fields.insert("told".into(), JsonValue::Bool(true));
            Ok(None)
        })
    });
    if let Err(e) = r {
        wefton_foundation::eprintln_clean!("turn_told_unmarked: {}", stable_reason(&e));
    }
}

fn mark_started(c: &SessionCoordinator, project: &str, turn_id: &str) {
    if let Ok(mut s) = c.intent_started.lock() {
        s.entry(project.to_string())
            .or_default()
            .insert(turn_id.to_string());
    }
}

/// Checks from the task row whether this intent is over; nothing else ends it but success.
fn over_reason(
    c: &SessionCoordinator,
    intent: &Intent,
    reply: Option<&wefton_contracts::turn_text::FinalAnswer>,
) -> Result<Option<(Option<String>, &'static str)>, WeftonError> {
    let s = store(c, &intent.project_id)?;
    let closed = |st: Option<&str>| matches!(st, Some("DONE" | "FAILED" | "CANCELLED"));
    if intent.role == "reviewer" {
        let req_id = super::super::verdict_intake::original_request(
            s,
            &intent.project_id,
            &intent.agent_id,
            &intent.message_id,
        )?;
        let Some(msg) = s.get("messages", &req_id)? else {
            return Ok(None);
        };
        let Some(tid) = text(&msg.fields, "task_id").filter(|id| plain_id(id)) else {
            return Ok(None);
        };
        let Some(task) = s.get("tasks", tid)? else {
            return Ok(None);
        };
        if text(&msg.fields, "project_id") == Some(intent.project_id.as_str())
            && text(&msg.fields, "to") == Some(intent.agent_id.as_str())
            && matches!(msg.fields.get("body"), Some(JsonValue::Object(body)) if text(body, "kind") == Some("review_request") && text(body, "taskId") == Some(tid) && text(body, "reviewPart").is_some())
            && super::super::verdict_intake::recorded_part(
                s,
                &intent.project_id,
                &intent.agent_id,
                &req_id,
                tid,
            )?
            .is_some()
        {
            return Ok(None);
        }
        if closed(text(&task.fields, "state")) {
            return Ok(Some((Some(tid.into()), "intent_task_closed")));
        }
        if let Some(JsonValue::Object(body)) = msg.fields.get("body")
            && text(body, "kind") == Some("review_request")
            && count(body, "reportRevision") > 0
            && count(&task.fields, "reportRevision") > count(body, "reportRevision")
        {
            return Ok(Some((Some(tid.into()), "intent_review_superseded")));
        }
        return Ok(None);
    }
    let msg = s.get("messages", &intent.message_id)?;
    let own = msg.as_ref().and_then(|r| text(&r.fields, "task_id"));
    let named = match reply {
        Some(reply) => super::named::named_task(c, &intent.project_id, reply)?,
        None => None,
    };
    let Some(tid) = named.as_deref().or(own).filter(|id| plain_id(id)) else {
        return Ok(None);
    };
    let Some(task) = s.get("tasks", tid)? else {
        return Ok(None);
    };
    if closed(text(&task.fields, "state")) {
        return Ok(Some((Some(tid.into()), "intent_task_closed")));
    }
    let held_task = intent.held.mine.contains_key(tid) || intent.held.handed.contains_key(tid);
    let msg_assign = own == Some(tid) && msg.as_ref().is_some_and(|r| {
        text(&r.fields, "type") == Some("TASK_ASSIGN")
            || (text(&r.fields, "type") == Some("QUESTION")
                && matches!(r.fields.get("body"), Some(JsonValue::Object(b))
                    if b.get(wefton_feature_ports::required_checks::RETURN) == Some(&JsonValue::Bool(true))))
    });
    if held_task || msg_assign {
        if text(&task.fields, "assignee") != Some(intent.agent_id.as_str()) {
            return Ok(Some((Some(tid.into()), "intent_other_holder")));
        }
        let epoch = count(&task.fields, "ownerEpoch");
        if held_task && intent.held.at(tid, epoch).is_none() {
            return Ok(Some((Some(tid.into()), "intent_other_epoch")));
        }
        if msg_assign
            && let Some(r) = msg.as_ref()
            && super::assignment_epoch(r)?.is_some_and(|e| e != epoch)
        {
            return Ok(Some((Some(tid.into()), "intent_other_epoch")));
        }
    }
    Ok(None)
}

fn audit_over(
    c: &SessionCoordinator,
    turn: &TurnRequest,
    tid: Option<&str>,
    reason: &str,
) -> Result<(), WeftonError> {
    let mut f = std::collections::BTreeMap::from([
        ("reason".into(), JsonValue::String(reason.into())),
        (
            "outboxKey".into(),
            JsonValue::String(format!("intent-over:{}:{reason}", turn.turn_id)),
        ),
    ]);
    if let Some(tid) = tid {
        f.insert("taskId".into(), JsonValue::String(tid.into()));
    }
    super::append_audit(c, turn, "intent.over", f)
}

fn deliver_tell(c: &SessionCoordinator, intent: &Intent, turn: &TurnRequest, reason: &str) {
    match tell(c, intent, turn, reason, false) {
        Ok(true) => mark_told(c, &intent.project_id, &intent.turn_id),
        Ok(false) => {}
        Err(e) => wefton_foundation::eprintln_clean!("turn_tell_failed: {}", stable_reason(&e)),
    }
}

fn on_failure(c: &SessionCoordinator, intent: &Intent, turn: &TurnRequest, err: &WeftonError) {
    let (tries, told) = note_try(c, &intent.project_id, &intent.turn_id, err);
    if tries >= tries_before_tell(&intent.role) {
        mark_started(c, &intent.project_id, &intent.turn_id);
        if !told {
            deliver_tell(c, intent, turn, &told_reason(&intent.role, err));
        }
    }
}

/// An early row whose evidence never lands: after the same number of tries
/// as other settlements (`tries_before_tell`), the kept text settles marked
/// as early and the leader hears once what is missing and where the text is.
/// Rows whose follow-up never ran (anything but a failed evidence delivery)
/// keep retrying untouched.
fn on_early_failure(c: &SessionCoordinator, intent: &Intent, err: &WeftonError) {
    use super::super::kept_answer::{self, EarlySettled, RequestRun};
    let check = || {
        let store = store(c, &intent.project_id)?;
        let Some(row) = store.get(COLLECTION, &intent.turn_id)? else {
            return Ok(None);
        };
        let (key, turn) = kept_answer::checkpoint_request(c, &row, intent)?;
        let run = kept_answer::request_run(c, store, &key, &turn)?;
        let ahead = if let RequestRun::Ahead { reason, until } = run {
            kept_answer::announce_wait(c, &key, &turn, reason, until, &intent.reply)?;
            true
        } else {
            false
        };
        Ok::<_, WeftonError>(Some((row, ahead)))
    };
    let checked = check();
    let (tries, told) = note_try(c, &intent.project_id, &intent.turn_id, err);
    let Ok(Some((current, false))) = checked else {
        return;
    };
    if tries < tries_before_tell(&intent.role) {
        return;
    }
    mark_started(c, &intent.project_id, &intent.turn_id);
    // The replay just ran: re-read what it left, since the row above is
    // from before it. `followedUp` means the follow-up ran and only the
    // evidence delivery is still owed.
    let followed_up = current.fields.get("followedUp") == Some(&JsonValue::Bool(true));
    if !followed_up || intent.reply.trim().is_empty() {
        return;
    }
    let settled = kept_answer::settle_kept_early(c, &current, intent);
    match settled {
        Ok(EarlySettled::Settled(reply_id)) => {
            if told {
                remove(c, &intent.project_id, &intent.turn_id);
                return;
            }
            let Ok(turn) = intent.turn(c) else {
                return;
            };
            let reason = format!(
                "early evidence missing ({}); the draft is settled early as {reply_id}",
                told_reason(&intent.role, err),
            );
            match tell(c, intent, &turn, &reason, true) {
                Ok(true) => {
                    mark_told(c, &intent.project_id, &intent.turn_id);
                    remove(c, &intent.project_id, &intent.turn_id);
                }
                Ok(false) => {}
                Err(error) => {
                    wefton_foundation::eprintln_clean!(
                        "turn_tell_failed: {}",
                        stable_reason(&error)
                    );
                }
            }
        }
        Ok(EarlySettled::AlreadySettled) => {
            // Another turn settled the request: the draft stays kept here
            // and its evidence keeps retrying, but the leader hears once.
            if told {
                return;
            }
            let Ok(turn) = intent.turn(c) else {
                return;
            };
            let reason = format!(
                "early evidence missing ({}); the draft stays kept in turn {}",
                told_reason(&intent.role, err),
                intent.turn_id,
            );
            deliver_tell(c, intent, &turn, &reason);
        }
        Ok(EarlySettled::EvidenceOnly) => remove(c, &intent.project_id, &intent.turn_id),
        Ok(EarlySettled::Waiting) => {}
        Err(error) => {
            wefton_foundation::eprintln_clean!("early_settle_failed: {}", stable_reason(&error));
        }
    }
}

fn try_intent(c: &SessionCoordinator, intent: &Intent, turn: &TurnRequest) -> bool {
    let said = intent.text();
    let said = said.final_answer();
    match retried(c, || over_reason(c, intent, said.as_ref())) {
        Ok(Some((tid, over))) => match retried(c, || audit_over(c, turn, tid.as_deref(), over)) {
            Ok(()) => {
                remove(c, &intent.project_id, &intent.turn_id);
                false
            }
            Err(e) => {
                on_failure(c, intent, turn, &e);
                true
            }
        },
        Ok(None) => match retried(c, || act(c, intent, turn.clone())) {
            Ok(taken) => {
                super::super::retry_brief::maybe_retry_stop(
                    c,
                    &intent.project_id,
                    "after-register",
                );
                remove(c, &intent.project_id, &intent.turn_id);
                taken
            }
            Err(e) => {
                on_failure(c, intent, turn, &e);
                true
            }
        },
        Err(e) => {
            on_failure(c, intent, turn, &e);
            true
        }
    }
}

/// The kept record's last error, if it still waits to be taken up.
pub(crate) fn waiting_error(
    coordinator: &SessionCoordinator,
    project: &str,
    turn_id: &str,
) -> Result<Option<String>, WeftonError> {
    let row = retried(coordinator, || {
        store(coordinator, project)?.get(COLLECTION, turn_id)
    })?;
    Ok(row.and_then(|row| match row.fields.get("lastError") {
        Some(JsonValue::String(reason)) if !reason.is_empty() => Some(reason.clone()),
        _ => None,
    }))
}

/// Acts on a turn's record, if it is still there. True where the turn was
/// taken up here or waits to be; false where no record waits or the task
/// row showed the intent is over.
pub(crate) fn run(
    coordinator: &SessionCoordinator,
    project: &str,
    turn_id: &str,
    original: &TurnRequest,
) -> bool {
    let row = match retried(coordinator, || {
        store(coordinator, project)?.get(COLLECTION, turn_id)
    }) {
        Ok(Some(row)) => row,
        Ok(None) => return false,
        Err(_) => return true,
    };
    let Some(intent) = Intent::read(&row) else {
        return false;
    };
    let waited = try_intent(coordinator, &intent, original);
    if waited {
        match waiting_error(coordinator, project, turn_id) {
            Ok(Some(reason)) => wefton_foundation::eprintln_clean!(
                "result_waits: {reason}; the runner goes on with it / 稍後由背景執行器處理"
            ),
            Err(_) => wefton_foundation::eprintln_clean!(
                "result_waits: the kept result could not be read; the runner will try again / 無法讀取保留的結果，背景執行器會重試"
            ),
            Ok(None) => {}
        }
    }
    waited
}

/// One runner round's look at the records still due.
pub(crate) fn sweep(coordinator: &SessionCoordinator, project: &str) -> Result<(), WeftonError> {
    sweep_with_notice(coordinator, project, |turn_id, error| {
        wefton_foundation::eprintln_clean!(
            "pending turn record {turn_id}: not known (read failed: {})",
            stable_reason(error)
        );
    })
}

fn sweep_with_notice(
    coordinator: &SessionCoordinator,
    project: &str,
    notice: impl FnMut(&str, &WeftonError),
) -> Result<(), WeftonError> {
    use std::ops::Bound::{Excluded, Unbounded};
    take_files_in_with(coordinator, project, notice)?;
    let project_store = store(coordinator, project)?;
    const PAGE: usize = 256;
    let (rows, after) = {
        let mut cursors = coordinator.intent_cursor.lock().map_err(|_| {
            turn_context_error(
                ErrorCode::IntegrityFailure,
                "turn_intent_cursor_unavailable",
            )
        })?;
        let after = cursors.get(project).cloned().unwrap_or_default();
        let page = project_store.list_page(COLLECTION, &after, PAGE)?;
        match page.last().filter(|_| page.len() == PAGE) {
            Some(last) => {
                cursors.insert(project.to_owned(), last.id.clone());
            }
            None => {
                cursors.remove(project);
            }
        }
        (page, after)
    };
    let through = rows
        .last()
        .filter(|_| rows.len() == PAGE)
        .map(|row| row.id.as_str());
    let now = now_ms(coordinator);
    let had_before: Vec<String> = coordinator
        .intent_started
        .lock()
        .ok()
        .and_then(|started| {
            started.get(project).map(|set| {
                set.range::<str, _>((Excluded(after.as_str()), Unbounded))
                    .take_while(|id| through.is_none_or(|end| id.as_str() <= end))
                    .take(PAGE)
                    .cloned()
                    .collect()
            })
        })
        .unwrap_or_default();
    let mut keep = std::collections::BTreeSet::new();
    for row in rows {
        let Some(intent) = Intent::read(&row).filter(|intent| intent.project_id == project) else {
            continue;
        };
        let rests = count(&row.fields, "rests");
        let early = row.fields.get("early") != Some(&JsonValue::Bool(false));
        let ended = if early && rests > now {
            project_store
                .get("messages", &intent.message_id)?
                .is_some_and(|message| {
                    matches!(
                        text(&message.fields, "delivery_state"),
                        Some("ACKNOWLEDGED" | "FAILED" | "EXPIRED" | "WITHDRAWN")
                    )
                })
        } else {
            false
        };
        if early && rests > now && !ended {
            keep.insert(intent.turn_id);
            continue;
        }
        // Replay and answer-close use the same kernel-held seat lock. If a
        // turn or close has it, leave this intent for the next sweep.
        let options = wefton_state_ports::store::LockOptions {
            timeout: std::time::Duration::ZERO,
            ..wefton_state_ports::store::default_lock_options()
        };
        let _seat = match project_store.acquire_file_lock(
            &wefton_state_ports::store::seat_turn_lock_path(project, &intent.agent_id),
            &options,
        ) {
            Ok(lock) => lock,
            Err(_) => {
                keep.insert(intent.turn_id);
                continue;
            }
        };
        let checkpointed = row.fields.contains_key("end");
        let resting = rests > now && !ended;
        let startup_due = resting
            && !coordinator.intent_started.lock().is_ok_and(|s| {
                s.get(project)
                    .is_some_and(|set| set.contains(&intent.turn_id))
            });
        if checkpointed && (!resting || startup_due) {
            use super::super::host_agent_lock::with_agent_lock;
            let replayed = with_agent_lock(
                coordinator._services.as_ref(),
                project,
                &intent.agent_id,
                coordinator._runner_host.self_pid()?,
                |_fence| {
                    let Some(current) = project_store.get(COLLECTION, &row.id)? else {
                        return Ok(true);
                    };
                    let result = super::super::kept_answer::replay(coordinator, &current, &intent);
                    if early && let Err(error) = &result {
                        on_early_failure(coordinator, &intent, error);
                    }
                    result
                },
            );
            match replayed {
                Ok(true) => continue,
                Ok(false) => {}
                Err(error) if stable_reason(&error) == "agent_busy" => {
                    keep.insert(intent.turn_id);
                    continue;
                }
                Err(error) => {
                    keep.insert(intent.turn_id.clone());
                    if !early {
                        on_failure(coordinator, &intent, &intent.turn(coordinator)?, &error);
                    }
                    continue;
                }
            }
        }
        let age = now.saturating_sub(count(&row.fields, "atMs"));
        // The agent lock already proved the saved turn has no running host.
        if !checkpointed && rests == 0 && age < OWNED_MS {
            continue;
        }
        let tries = count(&row.fields, "tries");
        let told = row.fields.get("told") == Some(&JsonValue::Bool(true));
        let notice_owed = tries >= tries_before_tell(&intent.role) && !told;
        if resting && !startup_due && !notice_owed {
            keep.insert(intent.turn_id);
            continue;
        }
        let turn = intent.turn(coordinator)?;
        if resting && !startup_due {
            // Only the owed notice is retried while the intent itself rests.
            let over = if checkpointed {
                Ok(None)
            } else {
                let said = intent.text().final_answer();
                over_reason(coordinator, &intent, said.as_ref())
            };
            match over {
                Ok(Some((task_id, over))) => {
                    if audit_over(coordinator, &turn, task_id.as_deref(), over).is_ok() {
                        remove(coordinator, &intent.project_id, &intent.turn_id);
                    } else {
                        keep.insert(intent.turn_id);
                    }
                }
                Ok(None) => {
                    let reason = text(&row.fields, "lastErrorText")
                        .or_else(|| text(&row.fields, "lastError"))
                        .unwrap_or("unknown");
                    deliver_tell(coordinator, &intent, &turn, reason);
                    keep.insert(intent.turn_id);
                }
                Err(_) => {
                    keep.insert(intent.turn_id);
                }
            }
            continue;
        }
        if startup_due {
            mark_started(coordinator, &intent.project_id, &intent.turn_id);
        }
        if try_intent(coordinator, &intent, &turn) {
            keep.insert(intent.turn_id);
        }
    }
    if !had_before.is_empty()
        && let Ok(mut started) = coordinator.intent_started.lock()
        && let Some(project_set) = started.get_mut(project)
    {
        for id in had_before {
            if !keep.contains(&id) {
                project_set.remove(&id);
            }
        }
        if project_set.is_empty() {
            started.remove(project);
        }
    }
    Ok(())
}

pub(in crate::session_command) fn continue_early(
    coordinator: &SessionCoordinator,
    intent: &Intent,
    turn: &TurnRequest,
    reason: &str,
) -> Result<bool, WeftonError> {
    if !matches!(intent.role.as_str(), "worker" | "researcher") {
        return Ok(false);
    }
    if let Some((task, over)) = over_reason(coordinator, intent, None)? {
        audit_over(coordinator, turn, task.as_deref(), over)?;
        return Ok(false);
    }
    let agent = coordinator._services.get_agent(&intent.agent_id)?;
    super::continuation::go_on_checked(coordinator, &agent, turn, reason, &intent.processes)
}

/// Tells the leader why a result could not be written down after its tries.
/// Returns `Ok(true)` only when the notice and its keyed audit were written.
fn tell(
    coordinator: &SessionCoordinator,
    intent: &Intent,
    turn: &TurnRequest,
    reason: &str,
    settled_early: bool,
) -> Result<bool, WeftonError> {
    if intent.role == "reviewer" {
        return super::continuation::verdict_unrecorded(coordinator, turn, reason, settled_early);
    }
    let store = store(coordinator, &intent.project_id)?;
    let Some(task_id) = task_of(coordinator, store, intent, turn)? else {
        return Ok(false);
    };
    super::worker_outcome::unregistered(
        coordinator,
        turn,
        &task_id,
        &intent.reply,
        reason,
        &intent.processes,
    )
}

/// The task the report line names, else the one of the waking message.
fn task_of(
    coordinator: &SessionCoordinator,
    store: &dyn StorePort,
    intent: &Intent,
    turn: &TurnRequest,
) -> Result<Option<String>, WeftonError> {
    if let Some(said) = intent.text().final_answer()
        && let Some(task) = super::named::named_task(coordinator, &turn.project_id, &said)?
    {
        return Ok(Some(task));
    }
    Ok(store
        .get("messages", &intent.message_id)?
        .and_then(|row| text(&row.fields, "task_id").map(str::to_string)))
}

fn act(
    coordinator: &SessionCoordinator,
    intent: &Intent,
    turn: TurnRequest,
) -> Result<bool, WeftonError> {
    let unanswered = Some(intent.unanswered.as_str()).filter(|reason| !reason.is_empty());
    // Only a final answer is read for a directive; the draft of an
    // unfinished turn goes nowhere here.
    let said = intent.text().final_answer();
    if intent.role == "reviewer" {
        // A reviewer's TASK_REPORT is refused with the sentence naming the
        // assignee, like any seat that does not hold the task. Reviewers
        // never hold tasks; anything without a report line still goes to
        // the verdict below.
        let named = match said.as_ref() {
            Some(said) => super::named::named_task(coordinator, &turn.project_id, said)?,
            None => None,
        };
        if let Some(task_id) = named {
            let store = store(coordinator, &intent.project_id)?;
            if let Some(task) = store.get("tasks", &task_id)?
                && text(&task.fields, "assignee") != Some(intent.agent_id.as_str())
            {
                let holder = text(&task.fields, "assignee").unwrap_or("?");
                let en = format!("task {task_id} is assigned to {holder}, not to you");
                let zh = format!("任務 {task_id} 的負責人是 {holder}，不是你");
                super::named::refused(coordinator, &turn, &task_id, &en, &zh)?;
                return Ok(true);
            }
        }
        super::super::verdict_intake::process(
            coordinator,
            &turn,
            said.as_ref(),
            unanswered,
            &intent.processes,
        )?;
        return Ok(true);
    }
    if let Some(reason) = unanswered {
        if intent.message_id.starts_with("repair-confirm:") {
            // A confirmation has one request and its own deadline.
            return Ok(true);
        }
        let agent = coordinator._services.get_agent(&intent.agent_id)?;
        return super::continuation::go_on_checked(
            coordinator,
            &agent,
            &turn,
            reason,
            &intent.processes,
        );
    }
    register(coordinator, intent, &turn, said.as_ref())?;
    Ok(true)
}

/// One guard for complete, partial and blocked alike: a report counts only for
/// the assignment and the report count it was made under. `filed`: the task
/// holds this turn's report already, which `Ok(Some(true))` passes on.
fn guard(
    task: &StoredRecord,
    intent: &Intent,
    filed: bool,
) -> Result<Option<bool>, (&'static str, &'static str)> {
    let state = text(&task.fields, "state").unwrap_or_default();
    let done = matches!(state, "REPORTED" | "VERIFIED" | "DONE");
    if text(&task.fields, "assignee") != Some(intent.agent_id.as_str()) {
        return Err(("you are not its assignee", "你不是它目前的負責人"));
    }
    // The present assignment has to be the one the turn has for the task: a
    // sentence naming it, else the look at its start.
    let epoch = count(&task.fields, "ownerEpoch");
    let start = intent.held.mine.get(&task.id);
    let Some(seen) = intent.held.at(&task.id, epoch) else {
        if done && start.is_none() {
            return Ok(None);
        }
        return Err((
            "this assignment was not given to this turn",
            "這次指派並未交給這個回合",
        ));
    };
    // A report made while the turn ran is newer than what the turn began with.
    let seen = start.filter(|start| start.epoch == epoch).unwrap_or(seen);
    if filed {
        return Ok(Some(true));
    }
    if count(&task.fields, "reportRevision") != seen.revision {
        return if done {
            Ok(None)
        } else {
            Err(("a newer report is already in", "已有較新的回報"))
        };
    }
    match state {
        "ASSIGNED" | "IN_PROGRESS" => Ok(Some(false)),
        _ if done => Ok(None),
        _ => Err(("the task is not open", "任務目前不接受回報")),
    }
}

fn register(
    coordinator: &SessionCoordinator,
    intent: &Intent,
    turn: &TurnRequest,
    said: Option<&wefton_contracts::turn_text::FinalAnswer>,
) -> Result<(), WeftonError> {
    let worker = intent.role == "worker" && cfg!(target_os = "linux");
    if !worker && intent.role != "researcher" {
        return Ok(());
    }
    // A report is registered only from a final answer; the draft of an
    // unfinished turn files nothing.
    let Some(said) = said else {
        return Ok(());
    };
    let store = store(coordinator, &intent.project_id)?;
    let message = store.get("messages", &intent.message_id)?;
    let own = message
        .as_ref()
        .and_then(|row| text(&row.fields, "task_id"));
    let named = super::named::named_task(coordinator, &intent.project_id, said)?;
    let Some(task_id) = named.as_deref().or(own) else {
        return if worker { Ok(()) } else { Err(bad_id()) };
    };
    let bad_report = || {
        super::audit_reason(
            coordinator,
            turn,
            Some(task_id),
            "invalid_research_report",
            "invalid research report identifier",
        )
    };
    if !plain_id(task_id) || !plain_id(&intent.project_id) {
        bad_report();
        return Ok(());
    }
    let Some(task) = store.get("tasks", task_id)? else {
        if intent.role == "researcher" {
            bad_report();
            return Ok(());
        }
        return Err(bad_id());
    };
    if text(&task.fields, "projectId") != Some(intent.project_id.as_str()) {
        bad_report();
        return Ok(());
    }
    let filed = store.get(super::FILED, &intent.turn_id)?.is_some();
    let counted = match guard(&task, intent, filed) {
        Ok(Some(counted)) => counted,
        // Already in: only what the turn said is kept.
        Ok(None) => false,
        Err((en, zh)) => {
            if text(&task.fields, "assignee") != Some(intent.agent_id.as_str()) {
                // The seat is not the assignee. A TASK_REPORT line from it
                // is refused with a plain sentence naming the assignee; a
                // reply without one is an answer that goes to the asker,
                // nothing to register and no failure.
                if named.as_deref() != Some(task_id) {
                    return Ok(());
                }
                let holder = text(&task.fields, "assignee").unwrap_or("?");
                let en = format!("task {task_id} is assigned to {holder}, not to you");
                let zh = format!("任務 {task_id} 的負責人是 {holder}，不是你");
                return super::named::refused(coordinator, turn, task_id, &en, &zh);
            }
            return super::named::refused(coordinator, turn, task_id, en, zh);
        }
    };
    // The guard has shown that the turn saw this assignment.
    let epoch = count(&task.fields, "ownerEpoch");
    if intent.role == "researcher" {
        // Already filed by this record; a late reply is left to be refused below.
        if counted {
            return Ok(());
        }
        return super::register_research(coordinator, turn, task_id, said, epoch);
    }
    super::worker_outcome::record(
        coordinator,
        turn,
        &task,
        said,
        intent.can_continue,
        intent.stopped,
        &intent.processes,
        counted,
        epoch,
    )
}

#[cfg(test)]
mod tests;

#[test]
fn refused_report_notice_replay_keeps_one_copy_per_recipient() {
    with_notice_host(|host| {
        let turn = bare_turn(host, "p1", "a1", "m1", "t1").unwrap();
        for reason in ["original", "changed"] {
            named::refused(host, &turn, "task-1", reason, "未登記").unwrap();
        }
        assert_first_notice(host, "report-refused-writer:t1");
        assert_first_notice(host, "report-refused-leader:t1");
    });
}

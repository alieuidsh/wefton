//! Live seats for the dispatcher pack and the host's agent list.

use wefton_contracts::launch_answer::{
    CatalogRow, MachineFacts, StartAnswer, StartQuery, StartRefusal, answer,
};
use wefton_feature_ports::{compose::ServiceHandles, models::ModelService, plugins::PluginService};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::{Bounded, StatePorts, StorePort};

const MAX_SEATS: usize = 1024;
/// Most open assigned tasks read to derive seat business: one bounded
/// scan for the whole roster, never one per seat.
const MAX_OPEN_TASKS: usize = 4096;
const MAX_TASKS_SCANNED: usize = 65536;

fn field<'a>(value: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    match value {
        JsonValue::Object(fields) => fields.get(key),
        _ => None,
    }
}

fn text<'a>(value: &'a JsonValue, key: &str) -> Option<&'a str> {
    match field(value, key)? {
        JsonValue::String(value) if !value.is_empty() => Some(value),
        _ => None,
    }
}

fn refusal(reason: &'static str, en: &str, zh: &str) -> StartRefusal {
    StartRefusal {
        reason,
        message: format!("{en} / {zh}"),
        repair: None,
    }
}

pub struct Seat {
    pub id: String,
    pub name: String,
    pub role: String,
    pub runtime: Option<String>,
    pub model: Option<String>,
    pub level: Option<String>,
    pub status: String,
    pub busy: bool,
    pub task: Option<String>,
    pub turn: Option<String>,
    pub message: Option<String>,
    pub refusal: Option<StartRefusal>,
    pub not_checked: Option<String>,
}

impl Seat {
    pub fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "id": self.id, "name": self.name, "role": self.role,
            "runtime": self.runtime, "model": self.model, "level": self.level,
            "status": self.status, "busy": self.busy, "task": self.task,
            "turn": self.turn, "message": self.message,
            "canStart": self.refusal.is_none(),
            "reason": self.refusal.as_ref().map(|r| r.reason),
            "detail": self.refusal.as_ref().map(|r| &r.message),
            "repair": self.refusal.as_ref().and_then(|r| r.repair.as_deref()),
            "notChecked": self.not_checked,
        })
    }

    pub fn line(&self) -> String {
        let clean = |value: &str| value.replace(char::is_control, " ");
        let shown = |value: Option<&str>| clean(value.unwrap_or("-"));
        format!(
            "{} [{}] {} {} {} {} {} task={}{}",
            clean(&self.name),
            clean(&self.id),
            clean(&self.role),
            shown(self.runtime.as_deref()),
            shown(self.model.as_deref()),
            shown(self.level.as_deref()),
            if self.busy { "busy" } else { "free" },
            shown(self.task.as_deref()),
            self.refusal
                .as_ref()
                .map_or_else(String::new, |r| format!(" ({})", r.reason)),
        )
    }
}

/// Open tasks by assignee: a seat that owns assigned work is busy,
/// whatever its status word and current turn say (live 12-28: worker
/// seats with running turns showed "free task=-" because neither was
/// set, while the task list named them). One bounded scan; when the
/// project holds more open tasks than the cap, no seat is derived busy
/// from tasks, exactly as before.
fn assigned_open_tasks(store: &dyn StorePort, project: &str) -> Vec<(String, String)> {
    let rows = store.list_bounded(
        "tasks",
        &|row| {
            matches!(
                row.fields.get("state"),
                Some(JsonValue::String(state)) if state == "ASSIGNED" || state == "IN_PROGRESS"
            ) && matches!(
                row.fields.get("assignee"),
                Some(JsonValue::String(assignee)) if !assignee.is_empty()
            ) && matches!(
                row.fields.get("projectId"),
                Some(JsonValue::String(id)) if id == project
            )
        },
        MAX_OPEN_TASKS,
        MAX_TASKS_SCANNED,
    );
    match rows {
        Ok(Bounded::Complete(rows)) => rows
            .into_iter()
            .filter_map(|row| match row.fields.get("assignee") {
                Some(JsonValue::String(assignee)) => Some((assignee.clone(), row.id)),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn activity(store: &dyn StorePort, seat: &mut Seat, record: &JsonValue) -> Result<(), WeftonError> {
    // A seat with a current turn shows what it does, whatever its
    // status word says (live 12-28: seats with running turns showed
    // "free task=-" because their status was not BUSY).
    let Some(turn) = field(record, "currentTurn") else {
        return Ok(());
    };
    seat.turn = text(turn, "turnId").map(str::to_owned);
    seat.message = text(turn, "messageId").map(str::to_owned);
    if let Some(message) = &seat.message
        && let Some(record) = store.snapshot_record("messages", message)?
    {
        seat.task = text(&JsonValue::Object(record.fields), "task_id").map(str::to_owned);
    }
    Ok(())
}

fn occupied(seat: &Seat, record: &JsonValue, has_turn: bool) -> Option<StartRefusal> {
    if seat.status.as_str() == "RETIRED" {
        return Some(refusal(
            "agent_retired",
            "The seat is retired",
            "席位已退役",
        ));
    }
    // An idle worker can still own a task, for example while it waits
    // for an answer after its turn ended.
    if !has_turn && seat.task.is_some() {
        return Some(refusal(
            "agent_busy",
            "The seat owns an open task and has no current turn",
            "席位仍負責未結束的任務，目前沒有進行中的回合",
        ));
    }
    if seat.busy {
        return Some(refusal(
            "agent_busy",
            "A turn is assigned to the seat",
            "席位已有回合",
        ));
    }
    match seat.status.as_str() {
        "IDLE" if field(record, "paused") == Some(&JsonValue::Bool(true)) => {
            Some(refusal("agent_paused", "The seat is paused", "席位已暫停"))
        }
        "IDLE" => None,
        _ => Some(refusal(
            "agent_status_unknown",
            "Seat status is unknown",
            "席位狀態不明",
        )),
    }
}

/// Resolve readiness from one bounded roster and the same launch answer used
/// for dispatch planning. This does not reserve a seat or start a probe.
pub fn read(
    state: &dyn StatePorts,
    services: &ServiceHandles,
    project: &str,
    os: &str,
) -> Result<Vec<Seat>, WeftonError> {
    let error = |code, reason: &str, message: &str| WeftonError {
        code,
        message: message.into(),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    };
    let store = state.project_store(project)?;
    let Bounded::Complete(rows) =
        store.list_bounded("agents", &|_| true, MAX_SEATS, MAX_SEATS + 1)?
    else {
        return Err(error(
            ErrorCode::LimitExceeded,
            "agent_list_limit",
            "Project exceeds the seat list limit / 專案超過席位清單上限",
        ));
    };
    let inventory = services.manifest_inventory();
    let ready = |runtime: &str| {
        inventory.as_ref().ok().map(|rows| {
            rows.iter().any(|row| {
                row.id == runtime && row.state == wefton_contracts::proto_vocab::PluginState::Ready
            })
        })
    };
    let policy = services.stored_spawn_catalog();
    let catalog: Vec<_> = policy
        .as_ref()
        .ok()
        .into_iter()
        .flatten()
        .map(|row| CatalogRow {
            model: row.model.clone(),
            cli_id: row.cli_id.clone(),
            efforts: row.efforts.clone(),
            namespace: row.runtime.clone(),
        })
        .collect();
    let project_record = state.store().snapshot_record("projects", project)?;
    let network = project_record
        .as_ref()
        .and_then(|row| wefton_contracts::launch_answer::project_network(&row.fields));
    let mut owned: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
    for (seat, task) in assigned_open_tasks(store, project) {
        owned.entry(seat).or_insert(task);
    }
    let mut seats = Vec::new();
    for row in rows {
        let record = JsonValue::Object(row.fields);
        if text(&record, "projectId") != Some(project) {
            continue;
        }
        let runtime = text(&record, "runtimePluginId");
        // modelSelection records the source ("cell" or "explicit"). Only
        // the selected values belong in the launch query. Leave defaults unset.
        let model = text(&record, "modelId");
        let level = text(&record, "effort");
        let role = text(&record, "role").unwrap_or("unknown");
        let status = text(&record, "status").unwrap_or("unknown");
        // Busy is what the seat does, not what its status word says: a
        // current turn means busy even when the status was never flipped.
        let has_turn = !matches!(field(&record, "currentTurn"), None | Some(JsonValue::Null));
        let mut seat = Seat {
            name: text(&record, "name").unwrap_or(&row.id).to_owned(),
            id: row.id,
            role: role.into(),
            runtime: runtime.map(str::to_owned),
            model: model.map(str::to_owned),
            level: level.map(str::to_owned),
            status: status.into(),
            busy: status == "BUSY" || has_turn,
            task: None,
            turn: None,
            message: None,
            refusal: None,
            not_checked: None,
        };
        activity(store, &mut seat, &record)?;
        // Assigned open work means busy even when the status word was
        // never flipped and no current turn is recorded; the owned task
        // is shown, never "-".
        if let Some(task) = owned.get(&seat.id) {
            seat.busy = true;
            if seat.task.is_none() {
                seat.task = Some(task.clone());
            }
        }
        seat.refusal = occupied(&seat, &record, has_turn);
        if seat.refusal.is_none() {
            match runtime {
                Some(runtime) => {
                    let program_admitted = ready(runtime);
                    let manifest = runtime
                        .strip_prefix("unverified.")
                        .filter(|_| program_admitted == Some(true))
                        .and_then(|slug| super::model_check::community_live_manifest(state, slug));
                    let query = StartQuery {
                        runtime,
                        role,
                        os,
                        model,
                        effort: level,
                        network,
                        machine: MachineFacts {
                            program_admitted,
                            ..Default::default()
                        },
                        catalog: &catalog,
                        acp: wefton_contracts::acp_live_facts::acp_input_for(
                            os,
                            runtime,
                            manifest.as_ref(),
                            &catalog,
                            model,
                        ),
                        agent: Some(&seat.id),
                    };
                    match answer(&query) {
                        StartAnswer::Launch(_) if inventory.is_err() || policy.is_err() => {
                            seat.refusal = Some(refusal(
                                "launch_facts_unavailable",
                                "Runtime readiness or model policy is unavailable",
                                "無法取得執行環境就緒狀態或模型原則",
                            ));
                        }
                        StartAnswer::Launch(launch) => {
                            // A catalog fallback is not a model selected for this seat.
                            seat.model = launch.model;
                            seat.level = launch.effort;
                            seat.not_checked = launch.not_checked;
                        }
                        StartAnswer::Refused(refusal) => seat.refusal = Some(refusal),
                    }
                }
                None => {
                    seat.refusal = Some(refusal(
                        "runtime_unknown",
                        "The seat has no recorded runtime",
                        "席位沒有已記錄的執行環境",
                    ))
                }
            }
        }
        seats.push(seat);
    }
    seats.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
    Ok(seats)
}

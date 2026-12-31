//! What the Muse `turn_json_stream` wire says about the tools of a turn.
//!
//! The vendor runs every step as a task: `task.lifecycle.proposed` names its
//! kind, `started` begins it and one of the closing records ends it. A command
//! that yields into the background answers its call (`tool.result`) while the
//! task itself goes on, and its closing record may never reach this stream.

use crate::tool_fact;
use std::collections::BTreeMap;
use wefton_contracts::turn_contract::TurnEventKind;
use wefton_foundation::core_error::JsonValue;

/// Closing forms of a task.
const ENDED: [&str; 7] = [
    "completed",
    "failed",
    "cancelled",
    "rejected",
    "timed_out",
    "interrupted",
    "abandoned",
];
const LIFECYCLE: &str = "task.lifecycle.";

#[derive(Default)]
struct Task {
    kind: String,
    run: String,
    open: bool,
    background: bool,
}

#[derive(Default)]
pub(super) struct MuseTools {
    tasks: BTreeMap<String, Task>,
    calls: BTreeMap<String, String>,
}

fn object(value: &JsonValue) -> Option<&BTreeMap<String, JsonValue>> {
    match value {
        JsonValue::Object(fields) => Some(fields),
        _ => None,
    }
}

fn text<'a>(fields: &'a BTreeMap<String, JsonValue>, key: &str) -> Option<&'a str> {
    match fields.get(key) {
        Some(JsonValue::String(value)) if !value.is_empty() => Some(value),
        _ => None,
    }
}

impl MuseTools {
    /// The turn events one record stands for. Older streams carry no
    /// `payload_type` and yield nothing here.
    pub(super) fn observe(&mut self, record: &JsonValue) -> Vec<TurnEventKind> {
        let mut out = Vec::new();
        let Some((record_type, payload)) = object(record).and_then(|record| {
            Some((
                text(record, "payload_type")?,
                object(record.get("payload")?)?,
            ))
        }) else {
            return out;
        };
        if record_type == "tool.result" {
            self.answered(payload, &mut out);
            return out;
        }
        let Some(step) = record_type.strip_prefix(LIFECYCLE) else {
            return out;
        };
        let Some(id) = text(payload, "task_id") else {
            return out;
        };
        let event = payload.get("event").and_then(object);
        let task = self.tasks.entry(id.to_owned()).or_default();
        if let Some(run) = payload
            .get("run_stream")
            .and_then(object)
            .and_then(|run| text(run, "id"))
        {
            task.run = run.to_owned();
        }
        if let Some(event) = event {
            if let Some(kind) = text(event, "task_kind") {
                task.kind = kind.to_owned();
            }
            if let Some(call) =
                text(event, "idempotency_key").and_then(|key| key.strip_prefix("tool:"))
            {
                self.calls.insert(call.to_owned(), id.to_owned());
            }
        }
        match step {
            "started" => {
                task.open = true;
                let (kind, run) = (task.kind.clone(), task.run.clone());
                if kind.starts_with("model.") {
                    self.close_passed_over(&run, &mut out);
                }
                if !kind.is_empty() {
                    out.push(tool_fact::label(id, &kind));
                }
                out.push(TurnEventKind::ToolStart {
                    activity_id: id.to_owned(),
                });
            }
            "output" if task.open => out.push(tool_fact::output(id)),
            step if ENDED.contains(&step) => {
                task.open = false;
                task.background = false;
                out.push(TurnEventKind::ToolEnd {
                    activity_id: id.to_owned(),
                });
            }
            _ => {}
        }
        out
    }

    /// The call of a tool has its answer. A task still open then goes on
    /// behind the agent; one that was refused or failed is over.
    fn answered(&mut self, payload: &BTreeMap<String, JsonValue>, out: &mut Vec<TurnEventKind>) {
        let Some(id) = text(payload, "call_id").and_then(|call| self.calls.get(call)) else {
            return;
        };
        let succeeded = payload
            .get("correlation_facts")
            .and_then(object)
            .and_then(|facts| text(facts, "outcome"))
            .is_none_or(|outcome| outcome == "success");
        let Some(task) = self.tasks.get_mut(id).filter(|task| task.open) else {
            return;
        };
        if succeeded {
            task.background = true;
            out.push(tool_fact::background(id));
        } else {
            task.open = false;
            out.push(TurnEventKind::ToolEnd {
                activity_id: id.clone(),
            });
        }
    }

    /// A new step of the model proves that every tool it was waiting for has
    /// answered: one still open and not in the background lost its end.
    fn close_passed_over(&mut self, run: &str, out: &mut Vec<TurnEventKind>) {
        for (id, task) in &mut self.tasks {
            if task.open && !task.background && task.run == run && task.kind.starts_with("tool.") {
                task.open = false;
                out.push(TurnEventKind::ToolEnd {
                    activity_id: id.clone(),
                });
            }
        }
    }
}

#[cfg(test)]
#[path = "muse_tools_tests.rs"]
mod tests;

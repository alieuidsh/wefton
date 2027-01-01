//! Signs of life of a running turn: when the runtime last did something, and
//! which tools are running. Written to the runner's row of the turn, so that
//! `runner status` speaks of what happens now, and kept for the message about
//! a turn a time limit ended.

use std::collections::BTreeMap;

use wefton_contracts::turn_contract::{TurnEvent, TurnEventKind};
use wefton_execution_ports::clock::ClockPort;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::StorePort;

use crate::turn_dispatch::DurableObservation;

const RUNNING: &str = "runner-running";
/// The row is written at most this often.
const WRITE_EVERY_MS: u64 = 5_000;
const LISTED: usize = 6;

struct Tool {
    started_ms: u64,
    background: bool,
}

#[derive(Default)]
struct Facts {
    tools: BTreeMap<String, Tool>,
    labels: BTreeMap<String, String>,
    last_sign_ms: u64,
    last_tool: Option<(String, String, u64, Option<u64>)>,
}

impl Facts {
    /// Takes one event in; true when it is a sign of life.
    fn take(&mut self, event: &TurnEventKind, now: u64) -> bool {
        match event {
            TurnEventKind::Text { text } if !text.is_empty() => {}
            TurnEventKind::ToolStart { activity_id } => {
                let std::collections::btree_map::Entry::Vacant(slot) =
                    self.tools.entry(activity_id.clone())
                else {
                    return false;
                };
                slot.insert(Tool {
                    started_ms: now,
                    background: false,
                });
                let label = self
                    .labels
                    .get(activity_id)
                    .cloned()
                    .unwrap_or_else(|| "tool".into());
                self.last_tool = Some((activity_id.clone(), label, now, None));
            }
            TurnEventKind::ToolEnd { activity_id } => {
                if self.tools.remove(activity_id).is_none() {
                    return false;
                }
                self.labels.remove(activity_id);
                if let Some((_, _, _, ended)) =
                    self.last_tool.as_mut().filter(|(id, ..)| id == activity_id)
                {
                    *ended = Some(now);
                }
            }
            TurnEventKind::Progress {
                detail: JsonValue::Object(fields),
            } => {
                let text = |key: &str| match fields.get(key) {
                    Some(JsonValue::String(value)) => Some(value.as_str()),
                    _ => None,
                };
                let Some(id) = text("activity_id") else {
                    return false;
                };
                match text("kind") {
                    Some("tool_label" | "tool_command") => {
                        if let Some(label) = text("label") {
                            self.labels.insert(id.into(), label.into());
                        }
                        return false;
                    }
                    Some("tool_background") => {
                        let Some(tool) = self.tools.get_mut(id).filter(|tool| !tool.background)
                        else {
                            return false;
                        };
                        tool.background = true;
                    }
                    Some("tool_output") if self.tools.contains_key(id) => {}
                    _ => return false,
                }
            }
            _ => return false,
        }
        self.last_sign_ms = now;
        true
    }

    /// The newest tool the turn waits for: an older one may only have lost its
    /// end.
    fn foreground_tool(&self) -> Option<(&str, u64)> {
        self.tools
            .iter()
            .filter(|(_, tool)| !tool.background)
            .max_by_key(|(_, tool)| tool.started_ms)
            .map(|(id, tool)| (id.as_str(), tool.started_ms))
    }

    /// The tools not reported as over, oldest first, with their age.
    fn running(&self, now: u64) -> Vec<(String, u64, bool)> {
        let mut all: Vec<_> = self
            .tools
            .iter()
            .map(|(id, tool)| {
                let label = self.labels.get(id).cloned().unwrap_or("tool".into());
                (label, now.saturating_sub(tool.started_ms), tool.background)
            })
            .collect();
        all.sort_by_key(|tool| std::cmp::Reverse(tool.1));
        all.truncate(LISTED);
        all
    }
}

/// Where a turn stood when a time limit ended it.
pub(super) struct AtLimit {
    pub reason: String,
    pub running: Vec<(String, u64, bool)>,
}

pub(super) struct TurnSigns<'a> {
    inner: &'a mut dyn DurableObservation,
    store: &'a dyn StorePort,
    clock: &'a dyn ClockPort,
    runner_row: String,
    run_id: &'a str,
    facts: Facts,
    written_ms: Option<u64>,
    unwritten: bool,
    pub at_limit: Option<AtLimit>,
}

impl<'a> TurnSigns<'a> {
    pub(super) fn new(
        inner: &'a mut dyn DurableObservation,
        store: &'a dyn StorePort,
        clock: &'a dyn ClockPort,
        work: &'a wefton_contracts::platform_tree_records::WorkIdentity,
    ) -> Self {
        Self {
            inner,
            store,
            clock,
            runner_row: format!("{}:{}", work.project_id, work.agent_id),
            run_id: &work.run_id,
            facts: Facts::default(),
            written_ms: None,
            unwritten: false,
            at_limit: None,
        }
    }

    pub(super) fn last_tool(&self) -> Option<(String, u64)> {
        let (_, label, started, ended) = self.facts.last_tool.as_ref()?;
        Some((
            label.clone(),
            ended.unwrap_or_else(|| self.now()).saturating_sub(*started),
        ))
    }

    fn now(&self) -> u64 {
        self.clock
            .now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .and_then(|since| u64::try_from(since.as_millis()).ok())
            .unwrap_or(0)
    }

    /// Writes what is not written yet. Status is a convenience: a store that
    /// is busy or fails never disturbs the turn.
    fn flush(&mut self, now: u64) {
        let early = |at: u64| now < at.saturating_add(WRITE_EVERY_MS);
        if !self.unwritten || self.written_ms.is_some_and(early) {
            return;
        }
        self.written_ms = Some(now);
        let number = |value| JsonValue::Number(JsonNumber::Unsigned(value));
        let sign = number(self.facts.last_sign_ms);
        let tool = self.facts.foreground_tool();
        let since = tool.map_or(JsonValue::Null, |(_, at)| number(at));
        let label = tool
            .and_then(|(id, _)| self.facts.labels.get(id))
            .map_or(JsonValue::Null, |label| JsonValue::String(label.clone()));
        self.unwritten = wefton_state_ports::store::without_lock_wait(|| {
            self.store.update(RUNNING, &self.runner_row, None, &mut |current| {
                if !matches!(current.fields.get("run_id"), Some(JsonValue::String(run)) if run == self.run_id) {
                    return Err(WeftonError {
                        code: ErrorCode::Conflict,
                        message: "Runner status row belongs to a different run".into(),
                        details: Default::default(),
                    });
                }
                for name in ["sign_ms", "last_activity_ms", "last_activity_at"] {
                    current.fields.insert(name.into(), sign.clone());
                }
                current.fields.insert("tool_since_ms".into(), since.clone());
                current.fields.insert("tool_label".into(), label.clone());
                Ok(None)
            }).is_err()
        });
    }
}

impl DurableObservation for TurnSigns<'_> {
    fn tick(&mut self) -> Result<(), WeftonError> {
        let now = self.now();
        self.flush(now);
        self.inner.tick()
    }

    fn event(&mut self, event: &TurnEvent) -> Result<(), WeftonError> {
        let now = self.now();
        if self.facts.take(&event.event, now) {
            self.unwritten = true;
            self.flush(now);
        }
        self.inner.event(event)
    }

    fn timeout(&mut self, reason: &str) -> Result<(), WeftonError> {
        self.at_limit = Some(AtLimit {
            reason: reason.to_string(),
            running: self.facts.running(self.now()),
        });
        self.inner.timeout(reason)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start(id: &str) -> TurnEventKind {
        TurnEventKind::ToolStart {
            activity_id: id.into(),
        }
    }

    #[test]
    fn repeated_or_unknown_tool_events_do_not_refresh_runner_status() {
        let mut facts = Facts::default();
        let fact = |kind: &str| TurnEventKind::Progress {
            detail: JsonValue::Object(
                [
                    ("kind".into(), JsonValue::String(kind.into())),
                    ("activity_id".into(), JsonValue::String("build".into())),
                ]
                .into(),
            ),
        };
        let end = TurnEventKind::ToolEnd {
            activity_id: "build".into(),
        };
        assert!(facts.take(&start("build"), 1));
        assert!(!facts.take(&start("build"), 2));
        assert_eq!(facts.last_sign_ms, 1);
        assert!(facts.take(&fact("tool_background"), 3));
        assert!(!facts.take(&fact("tool_background"), 4));
        assert!(facts.take(&fact("tool_output"), 5));
        assert!(facts.take(&end, 6));
        assert!(!facts.take(&fact("tool_output"), 7));
        assert!(!facts.take(&fact("tool_background"), 8));
        assert!(!facts.take(&end, 9));
        assert_eq!(facts.last_sign_ms, 6);
        assert_eq!(facts.last_tool.unwrap().2, 1);
    }

    #[test]
    fn the_age_shown_is_the_newest_tools_not_that_of_a_lost_one() {
        let mut facts = Facts::default();
        assert!(facts.take(&start("lost"), 1_000));
        assert!(facts.take(&start("now"), 9_000));
        assert_eq!(facts.foreground_tool(), Some(("now", 9_000)));
        facts.take(
            &TurnEventKind::ToolEnd {
                activity_id: "now".into(),
            },
            10_000,
        );
        assert_eq!(facts.foreground_tool(), Some(("lost", 1_000)));
        assert_eq!(facts.last_sign_ms, 10_000);
    }
}

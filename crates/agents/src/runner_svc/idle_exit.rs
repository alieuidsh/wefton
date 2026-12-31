use super::*;
use wefton_state_ports::store::RecordReader;

/// Default idle window before a resident runner exits when idle.
pub const DEFAULT_IDLE_EXIT_MINUTES: u64 = 10;
/// Largest configurable idle window, matching the policy range.
pub const MAX_IDLE_EXIT_MINUTES: u64 = 1440;

const MS_PER_MINUTE: u64 = 60_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdleExitConfig {
    pub window_ms: u64,
    pub stay_resident: bool,
}

pub fn default_idle_exit_config() -> IdleExitConfig {
    IdleExitConfig {
        window_ms: DEFAULT_IDLE_EXIT_MINUTES * MS_PER_MINUTE,
        stay_resident: false,
    }
}

fn idle_minutes(limits: &JsonValue) -> Option<u64> {
    match limits {
        JsonValue::Object(top) => match top.get("runner") {
            Some(JsonValue::Object(section)) => match section.get("idle_exit_minutes") {
                Some(JsonValue::Number(number)) => number.as_u64(),
                _ => None,
            },
            _ => None,
        },
        _ => None,
    }
}

fn stay_resident(limits: &JsonValue) -> bool {
    match limits {
        JsonValue::Object(top) => match top.get("runner") {
            Some(JsonValue::Object(section)) => {
                matches!(section.get("stay_resident"), Some(JsonValue::Bool(true)))
            }
            _ => false,
        },
        _ => false,
    }
}

pub fn resolve_idle_exit_config(limits: &JsonValue) -> IdleExitConfig {
    let window_ms = match idle_minutes(limits) {
        Some(minutes) if (1..=MAX_IDLE_EXIT_MINUTES).contains(&minutes) => {
            minutes.saturating_mul(MS_PER_MINUTE)
        }
        _ => DEFAULT_IDLE_EXIT_MINUTES * MS_PER_MINUTE,
    };
    IdleExitConfig {
        window_ms,
        stay_resident: stay_resident(limits),
    }
}

pub(super) fn idle_config_of(runner: &RunnerService) -> IdleExitConfig {
    runner
        .idle_exit
        .clone()
        .unwrap_or_else(default_idle_exit_config)
}

/// A resident runner is busy while it still holds live children, running
/// rows, or servable waiting rows; while a servable message waits for an
/// agent; while an open task waits only on a quota or rate hold; or while a
/// timer sweep still watches an item whose alert has not fired. Waiting rows
/// for retired or paused agents never count: they cannot be served (a resume
/// restarts the runner through a fresh start), so they must not keep the
/// runner resident forever. Their notices are still written every round.
pub(super) fn daemon_has_work(
    runner: &RunnerService,
    project_id: &str,
) -> Result<bool, WeftonError> {
    daemon_has_work_in(
        runner,
        RecordReader::Store(runner._state.store()),
        project_id,
        || current_holds(runner),
    )
}

pub(super) fn current_holds(runner: &RunnerService) -> Result<Vec<RunnerHold>, WeftonError> {
    match &runner.holds {
        Some(holds) => holds(runner._clock.now()),
        None => Ok(Vec::new()),
    }
}

pub(super) fn daemon_has_work_in(
    runner: &RunnerService,
    store: RecordReader<'_>,
    project_id: &str,
    holds: impl FnOnce() -> Result<Vec<RunnerHold>, WeftonError>,
) -> Result<bool, WeftonError> {
    let trees_busy = runner
        .wake_trees
        .lock()
        .map(|trees| trees.iter().any(|(_, exited)| !exited))
        .unwrap_or(true);
    if trees_busy {
        return Ok(true);
    }
    let running = store.list(COLL_RUNNING, &|record| {
        field_str(record, "project_id").as_deref() == Some(project_id)
    })?;
    if !running.is_empty() {
        return Ok(true);
    }
    if !store
        .list(wefton_contracts::request::COLLECTION, &|row| {
            field_str(row, "project_id").as_deref() == Some(project_id)
                && matches!(field_str(row, "state").as_deref(), Some("waits" | "held"))
        })?
        .is_empty()
    {
        return Ok(true);
    }
    if super::wake::read_waiting_rows(store, project_id)?
        .iter()
        .any(|row| {
            !matches!(
                row.reason,
                super::WaitingReason::AgentRetired
                    | super::WaitingReason::AgentPaused
                    | super::WaitingReason::LeaderIdentityOnly
            )
        })
    {
        return Ok(true);
    }
    if super::wake::has_servable_queued_work(runner, store, project_id)? {
        return Ok(true);
    }
    if super::loopguard::deferred_followup_pending(runner, store, project_id, holds)? {
        return Ok(true);
    }
    if super::timers::timer_work_pending(runner, store, project_id)? {
        return Ok(true);
    }
    if super::reminders::waiting(store, project_id)? {
        return Ok(true);
    }
    // A review that waits for a seat is looked at every round.
    let seat = |row: &wefton_state_ports::store::StoredRecord| {
        row.fields.contains_key("reviewSeatWait")
            && field_str(row, "state").as_deref() == Some("REPORTED")
            && !row.fields.contains_key("reviewRequestMessageId")
    };
    // Through the given reader: inside the hand-over's write transaction a
    // second store handle is refused (lock_order_violation).
    let waiting = store.list("tasks", &seat)?;
    Ok(!waiting.is_empty())
}

#[cfg(test)]
mod resolve_tests {
    use super::*;

    fn limits(fields: BTreeMap<String, JsonValue>) -> JsonValue {
        JsonValue::Object(BTreeMap::from([(
            "runner".to_string(),
            JsonValue::Object(fields),
        )]))
    }

    fn minutes(value: u64) -> JsonValue {
        JsonValue::Number(JsonNumber::Unsigned(value))
    }

    #[test]
    fn unset_limits_exit_after_ten_minutes() {
        let config = resolve_idle_exit_config(&JsonValue::Object(BTreeMap::new()));
        assert_eq!(config.window_ms, 600_000);
        assert!(!config.stay_resident);
    }

    #[test]
    fn configured_window_within_range_is_kept() {
        for (value, expected) in [(1, 60_000), (10, 600_000), (1440, 86_400_000)] {
            let config = resolve_idle_exit_config(&limits(BTreeMap::from([(
                "idle_exit_minutes".to_string(),
                minutes(value),
            )])));
            assert_eq!(config.window_ms, expected, "minutes {value}");
            assert!(!config.stay_resident);
        }
    }

    #[test]
    fn out_of_range_window_falls_back_to_default() {
        for value in [0, 1441, 100_000] {
            let config = resolve_idle_exit_config(&limits(BTreeMap::from([(
                "idle_exit_minutes".to_string(),
                minutes(value),
            )])));
            assert_eq!(config.window_ms, 600_000, "minutes {value}");
        }
    }

    #[test]
    fn wrong_type_window_falls_back_to_default() {
        let config = resolve_idle_exit_config(&limits(BTreeMap::from([(
            "idle_exit_minutes".to_string(),
            JsonValue::String("ten".to_string()),
        )])));
        assert_eq!(config.window_ms, 600_000);
    }

    #[test]
    fn stay_resident_opt_out_is_honored() {
        let config = resolve_idle_exit_config(&limits(BTreeMap::from([(
            "stay_resident".to_string(),
            JsonValue::Bool(true),
        )])));
        assert!(config.stay_resident);
        assert_eq!(config.window_ms, 600_000);
        let config = resolve_idle_exit_config(&limits(BTreeMap::from([(
            "stay_resident".to_string(),
            JsonValue::Bool(false),
        )])));
        assert!(!config.stay_resident);
    }
}

#[cfg(windows)]
#[test]
fn windows_idle_exit_default_matches_unix() {
    let config = resolve_idle_exit_config(&JsonValue::Object(BTreeMap::new()));
    assert_eq!(config.window_ms, DEFAULT_IDLE_EXIT_MINUTES * 60_000);
    assert!(!config.stay_resident);
    assert_eq!(MAX_IDLE_EXIT_MINUTES, 1440);
}

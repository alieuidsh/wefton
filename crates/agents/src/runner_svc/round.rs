use super::*;

pub(super) fn observe_stop(
    stopped: &mut dyn FnMut() -> Result<bool, WeftonError>,
) -> Result<(), WeftonError> {
    if stopped()? {
        return Err(conflict(
            "runner stopped",
            "runner_stopped",
            BTreeMap::new(),
        ));
    }
    Ok(())
}

/// The sleep between two rounds: every 250ms poll reads the stop through
/// the round boundary, so a gone folder ends the sleep at once and an
/// unreachable one counts at most once for the whole sleep, however long
/// the interval is. A finished sleep arms the next round.
pub(super) fn wait_interval(
    runner: &RunnerService,
    interval_ms: u64,
    boundary: &super::daemon::RoundBoundary,
    stopped: &mut dyn FnMut() -> Result<bool, WeftonError>,
    changed: impl Fn() -> bool,
) -> Result<bool, WeftonError> {
    let mut remaining = interval_ms.max(1);
    while remaining > 0 {
        if boundary.stop(stopped())? {
            return Ok(true);
        }
        // A turn child that already finished wakes the next round at once.
        if runner.wake_on_child && runner.child_wake.take() {
            let done = boundary.stop(stopped())?;
            if !done {
                boundary.begin_round();
            }
            return Ok(done);
        }
        if changed() {
            boundary.begin_round();
            return Ok(false);
        }
        let slice = remaining.min(250);
        let live_child = runner.wake_on_child
            && runner
                .wake_trees
                .lock()
                .is_ok_and(|trees| trees.iter().any(|(_, exited)| !*exited));
        if live_child {
            if runner.child_wake.wait_timeout(Duration::from_millis(slice)) {
                let done = boundary.stop(stopped())?;
                if !done {
                    boundary.begin_round();
                }
                return Ok(done);
            }
        } else {
            runner._clock.sleep(slice);
        }
        remaining -= slice;
    }
    let done = boundary.stop(stopped())?;
    if !done {
        boundary.begin_round();
    }
    Ok(done)
}

pub(super) fn quota_exhausted(
    runner: &RunnerService,
    project_id: &str,
) -> Result<Vec<QuotaExhaustedState>, WeftonError> {
    // Only the two quota actions, through the audit action index: the board
    // renders every status call and must not scan unrelated rows.
    let events = runner._state.audit().read_actions(
        &["runtime.quota_exhausted", "runtime.quota_cleared"],
        &mut |_| {},
    )?;
    let mut states: Vec<(String, Option<QuotaExhaustedState>)> = Vec::new();
    for event in events {
        let JsonValue::Object(data) = &event.data else {
            continue;
        };
        if data.get("projectId").and_then(json_str) != Some(project_id) {
            continue;
        }
        let Some(runtime) = data
            .get("runtime")
            .and_then(json_str)
            .filter(|v| !v.is_empty())
        else {
            continue;
        };
        // Keyed by quota group (runtime, pool, model scope), not runtime
        // alone, so an exhausted group does not hide another group.
        let event_pool = data
            .get("pool")
            .and_then(json_str)
            .map(str::to_owned)
            .unwrap_or_else(|| "subscription".to_owned());
        let event_scope = data
            .get("model_scope")
            .and_then(json_str)
            .or_else(|| data.get("modelScope").and_then(json_str))
            .or_else(|| data.get("model").and_then(json_str))
            .map(str::to_owned);
        let group_key = format!(
            "{runtime}\0{event_pool}\0{}",
            event_scope.as_deref().unwrap_or("")
        );
        let index = states.iter().position(|(key, _)| key == &group_key);
        if event.action == "runtime.quota_cleared" {
            if let Some(index) = index {
                states.remove(index);
            }
            continue;
        }
        if event.action != "runtime.quota_exhausted" {
            continue;
        }
        let reset = match data.get("resets_at") {
            None | Some(JsonValue::Null) => Some(None),
            Some(JsonValue::String(value)) => time_from_iso(value).map(Some),
            _ => None,
        };
        let state = reset.map(|resets_at| {
            let pool = data
                .get("pool")
                .and_then(json_str)
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    let text = data.get("text").and_then(json_str).unwrap_or("");
                    if text
                        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                        .any(|word| word.eq_ignore_ascii_case("free"))
                    {
                        "free".into()
                    } else {
                        "subscription".into()
                    }
                });
            QuotaExhaustedState {
                runtime: runtime.to_owned(),
                pool,
                model_scope: event_scope.clone(),
                agent_id: data
                    .get("agentId")
                    .and_then(json_str)
                    .unwrap_or("")
                    .to_owned(),
                agent_name: data
                    .get("agentName")
                    .and_then(json_str)
                    .unwrap_or("")
                    .to_owned(),
                resets_at,
                measured_at: event.ts,
            }
        });
        if let Some(index) = index {
            states[index].1 = state;
        } else {
            states.push((group_key, state));
        }
    }
    let now = runner._clock.now();
    Ok(states
        .into_iter()
        .filter_map(|(_, state)| state)
        .filter(|state| state.resets_at.is_none_or(|reset| reset > now))
        .collect())
}

#[cfg(feature = "stall-zero-b")]
type SafetyRound =
    fn(&RunnerService, &RunnerRequest, Option<(u32, u64)>) -> Result<(), WeftonError>;
#[cfg(feature = "stall-zero-b")]
pub(super) const SAFETY_ROUND: Option<SafetyRound> = Some(safety_round);

#[cfg(feature = "stall-zero-b")]
fn safety_round(
    runner: &RunnerService,
    request: &RunnerRequest,
    owner: Option<(u32, u64)>,
) -> Result<(), WeftonError> {
    let project = &request.project_id;
    if owner.is_none() {
        super::watchdog::sweep(runner, project, None)?;
    }
    let result = super::control::run_legacy_round(runner, request, owner);
    if owner.is_some() {
        if let Err(error) = result {
            if error.details.get("reason").and_then(json_str) == Some("runner_stopped") {
                return Ok(());
            }
            // A gone or unreachable folder ends the safety round like any
            // other: it is never swallowed into a background Ok.
            if !matches!(
                super::classify_store_error(&error),
                super::StoreError::Other
            ) {
                return Err(error);
            }
            wefton_foundation::eprintln_clean!(
                "wefton runner {project}: background round failed ({:?})",
                error.code
            );
        }
        return Ok(());
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_interval_wakes_at_once_when_a_child_exits() {
        use super::super::daemon::daemon_timer_fakes::{
            MemState, MemStore, NoBackend, NoProcess, NoSessions, TestClock, TestHost, TestProbe,
        };
        use std::sync::{Arc, Mutex};
        let state = Arc::new(MemState {
            store: MemStore::default(),
        });
        let clock = Arc::new(TestClock {
            state: state.clone(),
            sleeps: Mutex::new(Vec::new()),
        });
        let runner = crate::runner_svc::runner_service(
            state.clone(),
            Arc::new(NoBackend),
            Arc::new(NoSessions),
            clock.clone(),
            Arc::new(TestProbe {
                state,
                always_dead: false,
            }),
            Arc::new(TestHost { available: false }),
            Arc::new(NoProcess),
        )
        .with_wake_on_child(true);
        // Simulate a running child tree.
        runner
            .wake_trees
            .lock()
            .unwrap()
            .push((super::super::daemon::review_probe_tests::tree(), false));
        let wake = runner.child_wake.clone();
        let handle = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            wake.notify();
        });
        // Without the wake this waits out the 10 s interval: the 2 s race
        // below is what makes the test prove the wake (no clock read;
        // the channel timeout is the bound).
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let boundary = super::super::daemon::RoundBoundary::default();
                let mut stopped = || Ok(false);
                let ended =
                    wait_interval(&runner, 10_000, &boundary, &mut stopped, || false).unwrap();
                let _ = done_tx.send(ended);
            });
            let ended = done_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("the child-exit wake must arrive at once, not after the interval");
            assert!(!ended);
        });
        handle.join().unwrap();
        assert!(
            clock.sleeps.lock().unwrap().is_empty(),
            "expected wake via condvar without falling through to clock.sleep"
        );
    }

    #[test]
    fn stop_observer_reports_runner_stopped() {
        let mut observations = 0;
        let mut stopped = || {
            observations += 1;
            Ok(observations == 2)
        };
        assert!(observe_stop(&mut stopped).is_ok());
        let error = observe_stop(&mut stopped).expect_err("second observation stops the runner");
        assert_eq!(error.code, ErrorCode::Conflict);
        assert!(
            error.details.get("reason") == Some(&JsonValue::String("runner_stopped".into())),
            "stop reason matches"
        );
        assert_eq!(observations, 2);
    }

    #[test]
    fn pid_iso_time_bounds_and_roundtrip() {
        let instant = UNIX_EPOCH
            .checked_add(Duration::from_millis(1_794_542_400_000))
            .expect("fixture time");
        assert!(
            iso_from_time(instant).as_deref() == Some("2026-11-13T04:00:00.000Z"),
            "ISO writer"
        );
        assert_eq!(time_from_iso("2026-11-13T04:00:00.000Z"), Some(instant));
        assert_eq!(time_from_iso("not-a-date"), None);
        let beyond = UNIX_EPOCH
            .checked_add(Duration::from_secs(253_402_300_800))
            .expect("year 10000 supported");
        assert_eq!(iso_from_time(beyond), None);
    }

    #[test]
    fn stop_observer_preserves_read_error() {
        let mut stopped = || {
            Err(err(
                ErrorCode::Unsupported,
                "stop observation failed",
                BTreeMap::new(),
            ))
        };
        let error = observe_stop(&mut stopped).expect_err("stop observation failure must surface");
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert!(
            error.message == "stop observation failed",
            "error message matches"
        );
    }
}

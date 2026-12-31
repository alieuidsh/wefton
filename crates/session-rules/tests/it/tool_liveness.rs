//! The limit for a tool runs only while nothing else happens.

use wefton_session_rules::turn_supervisor::{
    ProgressEvent, TurnSupervisorConfig, TurnSupervisorState, TurnTimeoutReason, record_progress,
    timeout_reason_at, verified_turn_supervisor,
};

const MIN: u64 = 60_000;

fn supervisor() -> TurnSupervisorState {
    verified_turn_supervisor(
        &TurnSupervisorConfig {
            idle_ms: 10 * MIN,
            tool_cap_ms: 60 * MIN,
            total_ms: 360 * MIN,
            first_event_ms: Some(2 * MIN),
        },
        0,
    )
}

fn start(state: &mut TurnSupervisorState, id: &str, at: u64) {
    let event = ProgressEvent::ToolStart {
        activity_id: id.into(),
    };
    assert_eq!(record_progress(state, &event, at), None, "{id} at {at}");
}

fn end(state: &mut TurnSupervisorState, id: &str, at: u64) {
    let event = ProgressEvent::ToolEnd {
        activity_id: id.into(),
    };
    assert_eq!(record_progress(state, &event, at), None, "{id} at {at}");
}

/// Commands that start and end while one tool never reports its end.
fn keep_working(state: &mut TurnSupervisorState, from: u64, until: u64) {
    let mut at = from;
    while at < until {
        let id = format!("call-{at}");
        start(state, &id, at);
        end(state, &id, at + MIN);
        at += 5 * MIN;
    }
}

#[test]
fn a_lost_end_does_not_end_a_working_turn() {
    let mut state = supervisor();
    start(&mut state, "lost", MIN);
    keep_working(&mut state, 2 * MIN, 100 * MIN);
    assert_eq!(timeout_reason_at(&state, 100 * MIN), None);
    // Once nothing happens any more, the limit ends the turn.
    assert_eq!(
        timeout_reason_at(&state, 98 * MIN + 60 * MIN),
        Some(TurnTimeoutReason::TimeoutTool)
    );
}

#[test]
fn one_hanging_tool_is_still_ended() {
    let mut state = supervisor();
    start(&mut state, "hang", MIN);
    assert_eq!(timeout_reason_at(&state, 61 * MIN - 1), None);
    assert_eq!(
        timeout_reason_at(&state, 61 * MIN),
        Some(TurnTimeoutReason::TimeoutTool)
    );
}

#[test]
fn of_two_tools_at_once_the_hanging_one_counts_from_the_other_ones_end() {
    let mut state = supervisor();
    start(&mut state, "hang", MIN);
    start(&mut state, "quick", MIN);
    end(&mut state, "quick", 30 * MIN);
    assert_eq!(timeout_reason_at(&state, 90 * MIN - 1), None);
    assert_eq!(
        timeout_reason_at(&state, 90 * MIN),
        Some(TurnTimeoutReason::TimeoutTool)
    );
}

#[test]
fn a_working_turn_still_has_its_total_limit() {
    let mut state = supervisor();
    start(&mut state, "lost", MIN);
    keep_working(&mut state, 2 * MIN, 359 * MIN);
    assert_eq!(
        timeout_reason_at(&state, 360 * MIN),
        Some(TurnTimeoutReason::TimeoutTotal)
    );
}

#[test]
fn a_tool_that_prints_every_minute_for_ninety_minutes_is_alive() {
    let mut state = supervisor();
    start(&mut state, "build", MIN);
    for minute in 2..=90 {
        let printed = ProgressEvent::ToolOutput {
            activity_id: "build".into(),
        };
        assert_eq!(record_progress(&mut state, &printed, minute * MIN), None);
    }
    assert_eq!(timeout_reason_at(&state, 149 * MIN), None);
    assert_eq!(
        timeout_reason_at(&state, 150 * MIN),
        Some(TurnTimeoutReason::TimeoutTool)
    );
}

#[test]
fn an_agent_waiting_for_a_background_tool_has_the_tool_limit_not_the_silence_limit() {
    let mut state = supervisor();
    start(&mut state, "build", MIN);
    let behind = ProgressEvent::ToolBackground {
        activity_id: "build".into(),
    };
    assert_eq!(record_progress(&mut state, &behind, 6 * MIN), None);
    assert_eq!(timeout_reason_at(&state, 40 * MIN), None);
    // Once it reports its end, silence counts again.
    end(&mut state, "build", 40 * MIN);
    assert_eq!(
        timeout_reason_at(&state, 50 * MIN),
        Some(TurnTimeoutReason::TimeoutIdle)
    );
}

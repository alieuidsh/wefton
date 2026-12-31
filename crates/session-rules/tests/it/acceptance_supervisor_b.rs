use wefton_session_rules::turn_supervisor::{
    ProgressEvent, TurnSupervisorConfig, TurnTimeoutReason, record_progress, timeout_reason_at,
    turn_supervisor,
};

fn config(
    idle_ms: u64,
    tool_cap_ms: u64,
    total_ms: u64,
    first_event_ms: Option<u64>,
) -> TurnSupervisorConfig {
    TurnSupervisorConfig {
        idle_ms,
        tool_cap_ms,
        total_ms,
        first_event_ms,
    }
}

fn output(bytes: u64) -> ProgressEvent {
    ProgressEvent::Output { bytes }
}

fn tool_start(id: &str) -> ProgressEvent {
    ProgressEvent::ToolStart {
        activity_id: id.to_string(),
    }
}

#[test]
fn edge_state_awaits_first_event_when_configured() {
    let mut s = turn_supervisor(&config(1000, 60_000, 60_000, Some(200)), 0);
    assert!(s.awaiting_first_event);
    assert_eq!(s.first_event_ms, Some(200));
    assert!(record_progress(&mut s, &output(0), 100).is_none());
    assert!(s.awaiting_first_event);
    assert_eq!(s.last_activity_at_ms, 0);
    assert!(timeout_reason_at(&s, 199).is_none());
    assert!(matches!(
        timeout_reason_at(&s, 200),
        Some(TurnTimeoutReason::TimeoutIdle)
    ));
}

#[test]
fn edge_output_resets_idle_clock() {
    let mut s = turn_supervisor(&config(1000, 60_000, 60_000, None), 0);
    assert!(!s.awaiting_first_event);
    assert!(record_progress(&mut s, &output(10), 600).is_none());
    assert_eq!(s.last_activity_at_ms, 600);
    assert!(timeout_reason_at(&s, 1599).is_none());
    assert!(matches!(
        timeout_reason_at(&s, 1600),
        Some(TurnTimeoutReason::TimeoutIdle)
    ));
}

#[test]
fn edge_duplicate_tool_start_keeps_first_time() {
    let mut s = turn_supervisor(&config(600_000, 1000, 3_600_000, None), 0);
    assert!(record_progress(&mut s, &tool_start("a"), 0).is_none());
    assert!(record_progress(&mut s, &tool_start("a"), 500).is_none());
    assert_eq!(
        s.in_flight_tools,
        [("a".to_string(), 0)].into_iter().collect()
    );
    assert!(timeout_reason_at(&s, 999).is_none());
    assert!(matches!(
        timeout_reason_at(&s, 1000),
        Some(TurnTimeoutReason::TimeoutTool)
    ));
}

#[test]
fn edge_total_wins_over_tool_on_tie() {
    let mut s = turn_supervisor(&config(600_000, 1000, 1000, None), 0);
    assert!(record_progress(&mut s, &tool_start("tool-1"), 0).is_none());
    assert!(timeout_reason_at(&s, 999).is_none());
    assert!(matches!(
        timeout_reason_at(&s, 1000),
        Some(TurnTimeoutReason::TimeoutTotal)
    ));
}

#[test]
fn edge_tool_wins_over_idle_on_tie() {
    let mut s = turn_supervisor(&config(1000, 1000, 3_600_000, None), 0);
    assert!(record_progress(&mut s, &tool_start("tool-1"), 0).is_none());
    assert!(timeout_reason_at(&s, 999).is_none());
    assert!(matches!(
        timeout_reason_at(&s, 1000),
        Some(TurnTimeoutReason::TimeoutTool)
    ));
}

#[test]
fn edge_first_event_deadline() {
    let s = turn_supervisor(&config(1000, 60_000, 60_000, Some(200)), 0);
    assert!(timeout_reason_at(&s, 199).is_none());
    assert!(matches!(
        timeout_reason_at(&s, 200),
        Some(TurnTimeoutReason::TimeoutIdle)
    ));
}

#[test]
fn edge_progress_before_first_event_uses_idle() {
    let mut s = turn_supervisor(&config(1000, 60_000, 60_000, Some(200)), 0);
    assert!(record_progress(&mut s, &output(1), 100).is_none());
    assert!(!s.awaiting_first_event);
    assert_eq!(s.last_activity_at_ms, 100);
    assert!(timeout_reason_at(&s, 1099).is_none());
    assert!(matches!(
        timeout_reason_at(&s, 1100),
        Some(TurnTimeoutReason::TimeoutIdle)
    ));
}

#[test]
fn edge_progress_near_max_total_saturates() {
    let mut s = turn_supervisor(&config(u64::MAX, u64::MAX, u64::MAX - 1, None), 1_000_000);
    assert!(record_progress(&mut s, &output(1), 2_000_000).is_none());
    assert!(s.fired_reason.is_none());
    assert_eq!(s.last_activity_at_ms, 2_000_000);
}

#[test]
fn edge_query_zero_tool_cap_with_tool_in_flight() {
    let mut s = turn_supervisor(&config(1000, 0, 60_000, None), 0);
    s.in_flight_tools.insert("a".to_string(), 100);
    assert!(s.fired_reason.is_none());
    assert!(matches!(
        timeout_reason_at(&s, 100),
        Some(TurnTimeoutReason::TimeoutTool)
    ));
}

#[test]
fn edge_progress_zero_first_event_is_unset() {
    let mut s = turn_supervisor(&config(1000, 60_000, 60_000, Some(0)), 0);
    assert!(record_progress(&mut s, &output(0), 100).is_none());
    assert!(!s.awaiting_first_event);
    assert_eq!(s.last_activity_at_ms, 0);
    assert!(timeout_reason_at(&s, 999).is_none());
    assert!(matches!(
        timeout_reason_at(&s, 1000),
        Some(TurnTimeoutReason::TimeoutIdle)
    ));
}

#[test]
fn edge_zero_output_keeps_activity_at_start() {
    let mut s = turn_supervisor(&config(1000, 60_000, 60_000, None), 0);
    assert_eq!(s.last_activity_at_ms, s.started_at_ms);
    assert!(record_progress(&mut s, &output(0), 100).is_none());
    assert_eq!(s.last_activity_at_ms, 0);
    assert!(timeout_reason_at(&s, 999).is_none());
    assert!(matches!(
        timeout_reason_at(&s, 1000),
        Some(TurnTimeoutReason::TimeoutIdle)
    ));
}

#[test]
fn handover_supervisor_names_the_first_event_limit_not_silence() {
    use wefton_session_rules::turn_supervisor::turn_supervisor_from_hand_over;
    // The production shape: 10 min of silence, 2 min for the first sign.
    // A turn that never shows one ends by the first-event limit, so the
    // notice can name it instead of claiming 10 min of silence after 2.
    let mut state =
        turn_supervisor_from_hand_over(&config(600_000, 3_600_000, 21_600_000, Some(120_000)), 0);
    state.hand_over(50_000);
    assert_eq!(timeout_reason_at(&state, 169_999), None);
    assert_eq!(
        timeout_reason_at(&state, 170_000),
        Some(TurnTimeoutReason::TimeoutFirstEvent)
    );
}

#[test]
fn stall_zero_first_event_limit_is_independent_and_reports_first_event_timeout() {
    use wefton_session_rules::turn_supervisor::verified_turn_supervisor;
    let config = TurnSupervisorConfig {
        idle_ms: 2_000,
        first_event_ms: Some(5_000),
        tool_cap_ms: 8_000,
        total_ms: 10_000,
    };
    let state = verified_turn_supervisor(&config, 10);
    assert_eq!(timeout_reason_at(&state, 5_009), None);
    assert_eq!(
        timeout_reason_at(&state, 5_010),
        Some(TurnTimeoutReason::TimeoutFirstEvent)
    );
}

#[test]
fn stall_zero_tool_replays_and_cpu_do_not_advance_verified_activity() {
    use wefton_session_rules::turn_supervisor::verified_turn_supervisor;
    let config = TurnSupervisorConfig {
        idle_ms: 2_000,
        first_event_ms: Some(5_000),
        tool_cap_ms: 8_000,
        total_ms: 10_000,
    };
    let mut state = verified_turn_supervisor(&config, 0);
    let start = ProgressEvent::ToolStart {
        activity_id: "command".into(),
    };
    let end = ProgressEvent::ToolEnd {
        activity_id: "command".into(),
    };
    assert_eq!(record_progress(&mut state, &start, 100), None);
    assert_eq!(record_progress(&mut state, &start, 200), None);
    assert_eq!(state.last_activity_at_ms, 100);
    assert_eq!(record_progress(&mut state, &end, 300), None);
    assert_eq!(record_progress(&mut state, &end, 400), None);
    assert_eq!(record_progress(&mut state, &start, 500), None);
    assert_eq!(
        record_progress(&mut state, &ProgressEvent::CpuDelta { delta_ms: 1 }, 600),
        None
    );
    assert_eq!(
        record_progress(&mut state, &ProgressEvent::FileChange, 700),
        None
    );
    assert_eq!(state.last_activity_at_ms, 300);
    assert_eq!(
        timeout_reason_at(&state, 2_300),
        Some(TurnTimeoutReason::TimeoutIdle)
    );
}

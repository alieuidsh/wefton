use wefton_session_rules::turn_supervisor::{
    ProgressEvent, TurnSupervisorConfig, TurnTimeoutReason, default_turn_supervisor_config,
    record_progress, timeout_reason_at, turn_supervisor,
};

const MINUTE: u64 = 60_000;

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

fn tool_end(id: &str) -> ProgressEvent {
    ProgressEvent::ToolEnd {
        activity_id: id.to_string(),
    }
}

#[test]
fn s13c_t1_default_limits() {
    let c = default_turn_supervisor_config();
    assert_eq!(c.idle_ms, 600_000);
    assert_eq!(c.tool_cap_ms, 3_600_000);
    assert_eq!(c.total_ms, 21_600_000);
    assert_eq!(c.first_event_ms, Some(120_000));
}

#[test]
fn s13c_state_starts_at_supplied_time() {
    let s = turn_supervisor(&config(1000, 5000, 9000, None), 1234);
    assert_eq!(s.idle_ms, 1000);
    assert_eq!(s.tool_cap_ms, 5000);
    assert_eq!(s.total_ms, 9000);
    assert_eq!(s.first_event_ms, None);
    assert_eq!(s.started_at_ms, 1234);
    assert_eq!(s.last_activity_at_ms, 1234);
    assert!(!s.awaiting_first_event);
    assert!(s.in_flight_tools.is_empty());
    assert!(s.fired_reason.is_none());
}

#[test]
fn s13c_state_awaits_first_event_when_configured() {
    let s = turn_supervisor(&config(1000, 60_000, 60_000, Some(200)), 0);
    assert!(s.awaiting_first_event);
    assert_eq!(s.first_event_ms, Some(200));
}

#[test]
fn s13c_silent_turn_idles_out_exactly() {
    let s = turn_supervisor(&config(1000, 60_000, 60_000, None), 0);
    assert!(timeout_reason_at(&s, 999).is_none());
    assert!(matches!(
        timeout_reason_at(&s, 1000),
        Some(TurnTimeoutReason::TimeoutIdle)
    ));
}

#[test]
fn s13c_default_idle_is_ten_minutes() {
    let c = default_turn_supervisor_config();
    let silent = turn_supervisor(&c, 0);
    assert!(timeout_reason_at(&silent, 119_999).is_none());
    assert!(matches!(
        timeout_reason_at(&silent, 120_000),
        Some(TurnTimeoutReason::TimeoutIdle)
    ));
    let mut active = turn_supervisor(&c, 0);
    assert!(record_progress(&mut active, &output(1), 0).is_none());
    assert!(timeout_reason_at(&active, 599_999).is_none());
    assert!(matches!(
        timeout_reason_at(&active, 600_000),
        Some(TurnTimeoutReason::TimeoutIdle)
    ));
}

#[test]
fn s13c_output_resets_idle_clock() {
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
fn silence_counts_from_the_hand_over_and_the_total_from_the_start() {
    use wefton_session_rules::turn_supervisor::turn_supervisor_from_hand_over;
    let c = config(1000, 60_000, 60_000, Some(800));
    let mut slow = turn_supervisor_from_hand_over(&c, 0);
    assert_eq!(timeout_reason_at(&slow, 19_999), None);
    slow.hand_over(20_000);
    assert_eq!(timeout_reason_at(&slow, 20_799), None);
    assert_eq!(
        timeout_reason_at(&slow, 20_800),
        Some(TurnTimeoutReason::TimeoutFirstEvent)
    );
    assert!(record_progress(&mut slow, &output(1), 20_500).is_none());
    assert_eq!(timeout_reason_at(&slow, 21_499), None);
    assert_eq!(
        timeout_reason_at(&slow, 21_500),
        Some(TurnTimeoutReason::TimeoutIdle)
    );

    let never = turn_supervisor_from_hand_over(&c, 0);
    assert_eq!(
        timeout_reason_at(&never, 60_000),
        Some(TurnTimeoutReason::TimeoutTotal)
    );

    // The other supervisors keep their one origin.
    let mut plain = turn_supervisor(&c, 0);
    plain.hand_over(20_000);
    assert_eq!(plain, turn_supervisor(&c, 0));
}

#[test]
fn s13c_file_change_is_progress() {
    let mut s = turn_supervisor(&config(1000, 60_000, 60_000, None), 0);
    assert!(record_progress(&mut s, &ProgressEvent::FileChange, 600).is_none());
    assert_eq!(s.last_activity_at_ms, 600);
    assert!(timeout_reason_at(&s, 1000).is_none());
    assert!(timeout_reason_at(&s, 1599).is_none());
    assert!(matches!(
        timeout_reason_at(&s, 1600),
        Some(TurnTimeoutReason::TimeoutIdle)
    ));
}

#[test]
fn s13c_positive_cpu_delta_is_progress() {
    let mut s = turn_supervisor(&config(1000, 60_000, 60_000, None), 0);
    assert!(record_progress(&mut s, &ProgressEvent::CpuDelta { delta_ms: 5 }, 600).is_none());
    assert!(timeout_reason_at(&s, 1000).is_none());
    assert!(timeout_reason_at(&s, 1599).is_none());
    assert!(matches!(
        timeout_reason_at(&s, 1600),
        Some(TurnTimeoutReason::TimeoutIdle)
    ));
}

#[test]
fn s13c_zero_cpu_delta_is_not_progress() {
    let mut s = turn_supervisor(&config(1000, 60_000, 60_000, None), 0);
    assert!(record_progress(&mut s, &ProgressEvent::CpuDelta { delta_ms: 0 }, 600).is_none());
    assert_eq!(s.last_activity_at_ms, 0);
    assert!(matches!(
        timeout_reason_at(&s, 1000),
        Some(TurnTimeoutReason::TimeoutIdle)
    ));
}

#[test]
fn s13c_t2_seventy_ms_inactivity_limit() {
    let c = config(70, 60_000, 60_000, None);
    let silent = turn_supervisor(&c, 0);
    assert!(timeout_reason_at(&silent, 69).is_none());
    assert!(matches!(
        timeout_reason_at(&silent, 70),
        Some(TurnTimeoutReason::TimeoutIdle)
    ));
    let mut busy = turn_supervisor(&c, 0);
    for t in (10..=500).step_by(10) {
        assert!(record_progress(&mut busy, &ProgressEvent::CpuDelta { delta_ms: 10 }, t).is_none());
    }
    assert!(timeout_reason_at(&busy, 500).is_none());
    assert!(busy.fired_reason.is_none());
}

#[test]
fn s13c_chatty_turn_never_idles_out() {
    let mut s = turn_supervisor(&config(600_000, 3_600_000, 21_600_000, None), 0);
    for m in 1..=180u64 {
        assert!(record_progress(&mut s, &output(1), m * MINUTE).is_none());
    }
    assert!(s.fired_reason.is_none());
    assert!(timeout_reason_at(&s, 180 * MINUTE).is_none());
}

#[test]
fn s13c_t1_tool_runs_past_one_hour_to_cap() {
    let mut s = turn_supervisor(&config(600_000, 7_200_000, 21_600_000, None), 0);
    assert!(record_progress(&mut s, &tool_start("t"), 0).is_none());
    for m in 1..=119u64 {
        assert!(record_progress(&mut s, &output(1), m * MINUTE).is_none());
    }
    assert!(timeout_reason_at(&s, 3_660_000).is_none());
    let last_output = 119 * MINUTE;
    assert!(timeout_reason_at(&s, last_output + 7_199_999).is_none());
    assert!(matches!(
        timeout_reason_at(&s, last_output + 7_200_000),
        Some(TurnTimeoutReason::TimeoutTool)
    ));
}

#[test]
fn s13c_tool_cap_measured_from_last_sign_of_life() {
    let mut s = turn_supervisor(&config(600_000, 3_600_000, 21_600_000, None), 0);
    assert!(record_progress(&mut s, &tool_start("tool-1"), 0).is_none());
    for k in 1..=6u64 {
        assert!(record_progress(&mut s, &output(1), k * 9 * MINUTE).is_none());
    }
    let last_output = 6 * 9 * MINUTE;
    assert!(timeout_reason_at(&s, last_output + 3_599_999).is_none());
    assert!(matches!(
        timeout_reason_at(&s, last_output + 3_600_000),
        Some(TurnTimeoutReason::TimeoutTool)
    ));

    const TOOL_DELAY: u64 = 1_000_000;
    let cap = 3_600_000;
    let mut late = turn_supervisor(&config(600_000, cap, 21_600_000, None), 0);
    assert!(record_progress(&mut late, &output(1), 9 * MINUTE).is_none());
    assert!(record_progress(&mut late, &tool_start("late"), TOOL_DELAY).is_none());
    for k in 1..=5u64 {
        assert!(record_progress(&mut late, &output(1), TOOL_DELAY + k * 9 * MINUTE).is_none());
    }
    assert!(timeout_reason_at(&late, cap - 1).is_none());
    assert!(timeout_reason_at(&late, cap).is_none());
    let last_output = TOOL_DELAY + 5 * 9 * MINUTE;
    assert!(timeout_reason_at(&late, last_output + cap - 1).is_none());
    assert!(matches!(
        timeout_reason_at(&late, last_output + cap),
        Some(TurnTimeoutReason::TimeoutTool)
    ));
}

#[test]
fn s13c_remaining_tool_cap_counts_from_last_sign_of_life() {
    let mut s = turn_supervisor(&config(600_000, 1000, 3_600_000, None), 0);
    assert!(record_progress(&mut s, &tool_start("a"), 0).is_none());
    assert!(record_progress(&mut s, &tool_start("b"), 500).is_none());
    assert!(record_progress(&mut s, &tool_end("a"), 600).is_none());
    assert!(timeout_reason_at(&s, 1599).is_none());
    assert!(matches!(
        timeout_reason_at(&s, 1600),
        Some(TurnTimeoutReason::TimeoutTool)
    ));
}

#[test]
fn s13c_duplicate_tool_start_keeps_first_time() {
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
fn s13c_idle_paused_while_tool_in_flight() {
    let mut s = turn_supervisor(&config(1000, 3_600_000, 21_600_000, None), 0);
    assert!(record_progress(&mut s, &tool_start("a"), 0).is_none());
    assert!(record_progress(&mut s, &tool_start("b"), 500).is_none());
    assert!(record_progress(&mut s, &tool_end("a"), 5500).is_none());
    assert!(s.in_flight_tools.contains_key("b"));
    assert!(timeout_reason_at(&s, 10_500).is_none());
}

#[test]
fn s13c_idle_restarts_at_last_tool_end() {
    let mut s = turn_supervisor(&config(1000, 3_600_000, 21_600_000, None), 0);
    assert!(record_progress(&mut s, &tool_start("a"), 0).is_none());
    assert!(record_progress(&mut s, &tool_start("b"), 500).is_none());
    assert!(record_progress(&mut s, &tool_end("a"), 5500).is_none());
    assert!(record_progress(&mut s, &tool_end("b"), 10_500).is_none());
    assert!(s.in_flight_tools.is_empty());
    assert!(timeout_reason_at(&s, 11_499).is_none());
    assert!(matches!(
        timeout_reason_at(&s, 11_500),
        Some(TurnTimeoutReason::TimeoutIdle)
    ));
}

#[test]
fn s13c_unknown_tool_end_does_not_move_idle() {
    let mut s = turn_supervisor(&config(1000, 3_600_000, 21_600_000, None), 0);
    let before = s.in_flight_tools.clone();
    assert!(record_progress(&mut s, &tool_end("never-started"), 999).is_none());
    assert_eq!(s.in_flight_tools, before);
    assert_eq!(s.last_activity_at_ms, 0);
    assert!(matches!(
        timeout_reason_at(&s, 1000),
        Some(TurnTimeoutReason::TimeoutIdle)
    ));
}

#[test]
fn edge_unknown_tool_end_preserves_in_flight_tools() {
    let mut s = turn_supervisor(&config(1000, 60_000, 60_000, None), 0);
    assert!(record_progress(&mut s, &tool_start("a"), 100).is_none());
    assert!(record_progress(&mut s, &tool_end("missing"), 200).is_none());
    assert_eq!(
        s.in_flight_tools,
        [("a".to_string(), 100)].into_iter().collect()
    );
    assert_eq!(s.last_activity_at_ms, 100);
}

#[test]
fn s13c_total_is_absolute() {
    let mut s = turn_supervisor(&config(10_000, 60_000, 60_000, None), 0);
    for t in (5000..60_000).step_by(5000) {
        assert!(record_progress(&mut s, &output(1), t).is_none());
    }
    assert!(timeout_reason_at(&s, 59_999).is_none());
    assert!(matches!(
        timeout_reason_at(&s, 60_000),
        Some(TurnTimeoutReason::TimeoutTotal)
    ));
}

#[test]
fn s13c_total_wins_over_idle_on_tie() {
    let s = turn_supervisor(&config(1000, 60_000, 1000, None), 0);
    assert!(timeout_reason_at(&s, 999).is_none());
    assert!(matches!(
        timeout_reason_at(&s, 1000),
        Some(TurnTimeoutReason::TimeoutTotal)
    ));
}

#[test]
fn s13c_total_wins_over_tool_on_tie() {
    let mut s = turn_supervisor(&config(600_000, 1000, 1000, None), 0);
    assert!(record_progress(&mut s, &tool_start("tool-1"), 0).is_none());
    assert!(timeout_reason_at(&s, 999).is_none());
    assert!(matches!(
        timeout_reason_at(&s, 1000),
        Some(TurnTimeoutReason::TimeoutTotal)
    ));
}

#[test]
fn s13c_tool_wins_over_idle_on_tie() {
    let mut s = turn_supervisor(&config(1000, 1000, 3_600_000, None), 0);
    assert!(record_progress(&mut s, &tool_start("tool-1"), 0).is_none());
    assert!(timeout_reason_at(&s, 999).is_none());
    assert!(matches!(
        timeout_reason_at(&s, 1000),
        Some(TurnTimeoutReason::TimeoutTool)
    ));
}

#[test]
fn s13c_first_event_deadline() {
    let s = turn_supervisor(&config(1000, 60_000, 60_000, Some(200)), 0);
    assert!(timeout_reason_at(&s, 199).is_none());
    assert!(matches!(
        timeout_reason_at(&s, 200),
        Some(TurnTimeoutReason::TimeoutIdle)
    ));
}

#[test]
fn s13c_progress_before_first_event_uses_idle() {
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
fn s13c_first_event_capped_at_idle() {
    let s = turn_supervisor(&config(100, 1000, 1000, Some(500)), 0);
    assert!(timeout_reason_at(&s, 99).is_none());
    assert!(matches!(
        timeout_reason_at(&s, 100),
        Some(TurnTimeoutReason::TimeoutIdle)
    ));
}

#[test]
fn s13c_first_event_tie_total_wins() {
    let s = turn_supervisor(&config(1000, 1000, 200, Some(200)), 0);
    assert!(timeout_reason_at(&s, 199).is_none());
    assert!(matches!(
        timeout_reason_at(&s, 200),
        Some(TurnTimeoutReason::TimeoutTotal)
    ));
}

#[test]
fn s13c_single_fire_only() {
    let mut s = turn_supervisor(&config(1000, 60_000, 60_000, None), 0);
    assert!(matches!(
        record_progress(&mut s, &output(1), 1000),
        Some(TurnTimeoutReason::TimeoutIdle)
    ));
    assert!(matches!(
        s.fired_reason,
        Some(TurnTimeoutReason::TimeoutIdle)
    ));
    assert!(record_progress(&mut s, &output(1), 1100).is_none());
    assert!(record_progress(&mut s, &tool_start("t"), 1200).is_none());
    assert!(record_progress(&mut s, &tool_end("t"), 1300).is_none());
    assert!(matches!(
        s.fired_reason,
        Some(TurnTimeoutReason::TimeoutIdle)
    ));
    assert!(s.in_flight_tools.is_empty());
    assert_eq!(s.last_activity_at_ms, 0);
}

#[test]
fn s13c_late_progress_event_still_fires() {
    let mut s = turn_supervisor(&config(1000, 60_000, 60_000, None), 0);
    assert!(matches!(
        record_progress(&mut s, &output(10), 1500),
        Some(TurnTimeoutReason::TimeoutIdle)
    ));
    assert_eq!(s.last_activity_at_ms, 0);
    assert!(record_progress(&mut s, &output(10), 1500).is_none());
    assert!(matches!(
        s.fired_reason,
        Some(TurnTimeoutReason::TimeoutIdle)
    ));
}

#[test]
fn s13c_deadline_sum_saturates() {
    let s = turn_supervisor(&config(u64::MAX, u64::MAX, u64::MAX, None), 1_000_000);
    assert!(timeout_reason_at(&s, 2_000_000).is_none());
}

#[test]
fn s13c_now_before_start_gives_none() {
    let s = turn_supervisor(&config(1000, 60_000, 60_000, None), 5000);
    assert!(timeout_reason_at(&s, 4000).is_none());
}

#[test]
fn edge_zero_idle_fires_at_start() {
    let c = config(0, 60_000, 60_000, None);
    let s = turn_supervisor(&c, 100);
    assert!(timeout_reason_at(&s, 99).is_none());
    assert!(matches!(
        timeout_reason_at(&s, 100),
        Some(TurnTimeoutReason::TimeoutIdle)
    ));
    let mut r = turn_supervisor(&c, 100);
    assert!(matches!(
        record_progress(&mut r, &output(1), 100),
        Some(TurnTimeoutReason::TimeoutIdle)
    ));
    assert!(matches!(
        r.fired_reason,
        Some(TurnTimeoutReason::TimeoutIdle)
    ));
}

#[test]
fn edge_zero_tool_cap_fires_at_tool_start() {
    let mut s = turn_supervisor(&config(1000, 0, 60_000, None), 0);
    assert!(matches!(
        record_progress(&mut s, &tool_start("a"), 100),
        Some(TurnTimeoutReason::TimeoutTool)
    ));
    assert!(matches!(
        s.fired_reason,
        Some(TurnTimeoutReason::TimeoutTool)
    ));
}

#[test]
fn edge_zero_total_fires_at_start() {
    let c = config(1000, 1000, 0, None);
    let mut r = turn_supervisor(&c, 100);
    assert!(matches!(
        record_progress(&mut r, &output(1), 100),
        Some(TurnTimeoutReason::TimeoutTotal)
    ));
    let s = turn_supervisor(&c, 100);
    assert!(timeout_reason_at(&s, 99).is_none());
    assert!(matches!(
        timeout_reason_at(&s, 100),
        Some(TurnTimeoutReason::TimeoutTotal)
    ));
}

#[test]
fn edge_near_max_total_saturates() {
    let s = turn_supervisor(&config(u64::MAX, u64::MAX, u64::MAX - 1, None), 1_000_000);
    assert!(timeout_reason_at(&s, 2_000_000).is_none());
    assert!(timeout_reason_at(&s, u64::MAX - 1).is_none());
    assert!(matches!(
        timeout_reason_at(&s, u64::MAX),
        Some(TurnTimeoutReason::TimeoutTotal)
    ));
}

#[test]
fn edge_zero_first_event_is_unset() {
    let s = turn_supervisor(&config(1000, 60_000, 60_000, Some(0)), 0);
    assert!(!s.awaiting_first_event);
    assert!(timeout_reason_at(&s, 0).is_none());
    assert!(timeout_reason_at(&s, 999).is_none());
    assert!(matches!(
        timeout_reason_at(&s, 1000),
        Some(TurnTimeoutReason::TimeoutIdle)
    ));
}

#[test]
fn edge_first_event_none_uses_idle() {
    let s = turn_supervisor(&config(1000, 60_000, 60_000, None), 0);
    assert!(s.in_flight_tools.is_empty());
    assert!(!s.awaiting_first_event);
    assert!(s.fired_reason.is_none());
    assert!(timeout_reason_at(&s, 999).is_none());
    assert!(matches!(
        timeout_reason_at(&s, 1000),
        Some(TurnTimeoutReason::TimeoutIdle)
    ));
}

#[test]
fn edge_first_event_capped_at_idle_bounds() {
    let below = turn_supervisor(&config(100, 1000, 1000, Some(99)), 0);
    assert!(timeout_reason_at(&below, 98).is_none());
    assert!(matches!(
        timeout_reason_at(&below, 99),
        Some(TurnTimeoutReason::TimeoutIdle)
    ));
    let at = turn_supervisor(&config(100, 1000, 1000, Some(100)), 0);
    assert!(timeout_reason_at(&at, 99).is_none());
    assert!(matches!(
        timeout_reason_at(&at, 100),
        Some(TurnTimeoutReason::TimeoutIdle)
    ));
    let above = turn_supervisor(&config(100, 1000, 1000, Some(101)), 0);
    assert!(timeout_reason_at(&above, 99).is_none());
    assert!(matches!(
        timeout_reason_at(&above, 100),
        Some(TurnTimeoutReason::TimeoutIdle)
    ));
}

#[test]
fn edge_now_zero() {
    let mut s = turn_supervisor(&config(1000, 60_000, 60_000, None), 0);
    assert_eq!(s.started_at_ms, 0);
    assert_eq!(s.last_activity_at_ms, 0);
    assert!(timeout_reason_at(&s, 0).is_none());
    assert!(record_progress(&mut s, &output(1), 0).is_none());
    assert_eq!(s.last_activity_at_ms, 0);
    assert!(timeout_reason_at(&s, 999).is_none());
    assert!(matches!(
        timeout_reason_at(&s, 1000),
        Some(TurnTimeoutReason::TimeoutIdle)
    ));
}

#[test]
fn edge_duplicate_file_change() {
    let mut s = turn_supervisor(&config(1000, 60_000, 60_000, None), 0);
    assert!(record_progress(&mut s, &ProgressEvent::FileChange, 600).is_none());
    assert!(record_progress(&mut s, &ProgressEvent::FileChange, 600).is_none());
    assert_eq!(s.last_activity_at_ms, 600);
    assert!(timeout_reason_at(&s, 1599).is_none());
    assert!(matches!(
        timeout_reason_at(&s, 1600),
        Some(TurnTimeoutReason::TimeoutIdle)
    ));
}

#[test]
fn edge_zero_output_bytes_is_not_progress() {
    let mut s = turn_supervisor(&config(1000, 60_000, 60_000, Some(200)), 0);
    assert!(record_progress(&mut s, &output(0), 100).is_none());
    assert!(s.awaiting_first_event);
    assert_eq!(s.last_activity_at_ms, 0);
    assert!(matches!(
        timeout_reason_at(&s, 200),
        Some(TurnTimeoutReason::TimeoutIdle)
    ));
}

#[test]
fn edge_empty_and_odd_tool_ids() {
    let mut s = turn_supervisor(&config(600_000, 1000, 3_600_000, None), 0);
    assert!(record_progress(&mut s, &tool_start(""), 0).is_none());
    assert!(record_progress(&mut s, &tool_start(" "), 100).is_none());
    assert!(record_progress(&mut s, &tool_start("工具"), 200).is_none());
    assert_eq!(
        s.in_flight_tools,
        [
            ("".to_string(), 0),
            (" ".to_string(), 100),
            ("工具".to_string(), 200)
        ]
        .into_iter()
        .collect()
    );
    assert!(record_progress(&mut s, &tool_end(""), 300).is_none());
    assert!(record_progress(&mut s, &tool_end(" "), 400).is_none());
    assert_eq!(
        s.in_flight_tools,
        [("工具".to_string(), 200)].into_iter().collect()
    );
    // The limit counts from the last end, not from the open tool's start.
    assert!(timeout_reason_at(&s, 1399).is_none());
    assert!(matches!(
        timeout_reason_at(&s, 1400),
        Some(TurnTimeoutReason::TimeoutTool)
    ));
}

#[test]
fn edge_idle_deadline_bounds() {
    let c = config(1000, 60_000, 60_000, None);
    let s = turn_supervisor(&c, 0);
    assert!(s.in_flight_tools.is_empty());
    assert!(s.fired_reason.is_none());
    assert!(timeout_reason_at(&s, 999).is_none());
    assert!(matches!(
        timeout_reason_at(&s, 1001),
        Some(TurnTimeoutReason::TimeoutIdle)
    ));
    let mut early = turn_supervisor(&c, 0);
    assert!(record_progress(&mut early, &output(1), 999).is_none());
    assert!(early.in_flight_tools.is_empty());
    assert_eq!(early.last_activity_at_ms, 999);
    assert!(timeout_reason_at(&early, 1998).is_none());
    let mut late = turn_supervisor(&c, 0);
    assert!(matches!(
        record_progress(&mut late, &output(1), 1001),
        Some(TurnTimeoutReason::TimeoutIdle)
    ));
}

#[test]
fn edge_fired_reason_is_sticky() {
    let mut s = turn_supervisor(&config(1000, 60_000, 60_000, None), 0);
    assert!(matches!(
        record_progress(&mut s, &ProgressEvent::FileChange, 1000),
        Some(TurnTimeoutReason::TimeoutIdle)
    ));
    assert!(record_progress(&mut s, &output(1), 1100).is_none());
    assert!(matches!(
        s.fired_reason,
        Some(TurnTimeoutReason::TimeoutIdle)
    ));
    assert!(matches!(
        timeout_reason_at(&s, 5_000_000),
        Some(TurnTimeoutReason::TimeoutIdle)
    ));
    assert!(matches!(
        timeout_reason_at(&s, 0),
        Some(TurnTimeoutReason::TimeoutIdle)
    ));
}

#[test]
fn edge_started_at_bounds() {
    let s = turn_supervisor(&config(1000, 60_000, 60_000, None), 5000);
    assert!(timeout_reason_at(&s, 4999).is_none());
    assert!(timeout_reason_at(&s, 5000).is_none());
    assert!(timeout_reason_at(&s, 5001).is_none());
    assert!(matches!(
        timeout_reason_at(&s, 6000),
        Some(TurnTimeoutReason::TimeoutIdle)
    ));
}

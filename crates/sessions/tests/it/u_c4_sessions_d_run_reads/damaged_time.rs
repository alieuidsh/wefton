//! A damaged record timestamp is ignored, not a crash.

use super::*;

#[test]
fn run_durations_survive_a_damaged_timestamp() {
    let rig = rig();
    record_open(
        &rig.state.project,
        &ids("run_damaged", "s-damaged", "att-damaged"),
        "2026-01-01T00:00:00.12\u{20ac}Z",
        OpenAction::Open,
        None,
        Ok("runtime-1"),
    )
    .unwrap();
    let sessions = bound_service(&rig.handles, ServiceSlot::Sessions).unwrap();
    let BoundService::Sessions(sessions) = sessions else {
        panic!("missing session service")
    };
    // Either an answer or a typed error is acceptable; a panic is not.
    let _ = sessions.run_durations("p1", &["run_damaged".to_string()]);
}

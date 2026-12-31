//! ACCEPTANCE:

#[test]
fn unknown_runtime_mode_refused_before_transport_selection() {
    super::run_host_launch::run_host_launch_scenarios(&["fixture.unknown"]);
}

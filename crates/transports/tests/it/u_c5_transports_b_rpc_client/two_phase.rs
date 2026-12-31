use super::*;

#[test]
fn two_phase_close_joins_readers_before_removal() {
    let fake = Fake::new();
    fake.two_phase.store(true, Ordering::SeqCst);
    let rig = rig_with(fake.clone(), &opts(1000, 10));
    assert!(rig.chan.close(TreeCloseMode::Cancel, &turn(1000)).is_ok());
    assert_eq!(fake.stops.load(Ordering::SeqCst), 1);
    assert!(fake.out_returned.load(Ordering::SeqCst));
    assert_eq!(fake.close_count(), 1);
}

#[test]
fn two_phase_stuck_reader_retains_tree_and_reports_evidence() {
    let fake = Fake::new();
    fake.two_phase.store(true, Ordering::SeqCst);
    fake.stuck_reader.store(true, Ordering::SeqCst);
    let rig = rig_with(fake.clone(), &opts(1000, 10));
    let limit = TurnDeadline {
        expires_at: Instant::now() + Duration::from_millis(100),
        cleanup_budget: Duration::from_millis(100),
    };
    let error = rig.chan.close(TreeCloseMode::Cancel, &limit).unwrap_err();
    assert_eq!(reason(&error), "reader_join_timeout");
    assert_eq!(
        error.details.get("tree_id"),
        Some(&JsonValue::String("tree-1".into()))
    );
    assert_eq!(
        error.details.get("removal_pending"),
        Some(&JsonValue::Bool(true))
    );
    assert_eq!(fake.close_count(), 0);
    fake.end_pipes();
    assert!(rig.chan.close(TreeCloseMode::Cancel, &turn(1000)).is_ok());
    assert_eq!(fake.close_count(), 1);
}

#[test]
fn two_phase_stop_failure_never_removes_tree() {
    let fake = Fake::new();
    fake.two_phase.store(true, Ordering::SeqCst);
    fake.fail_stop.store(true, Ordering::SeqCst);
    let rig = rig_with(fake.clone(), &opts(1000, 10));
    assert!(rig.chan.close(TreeCloseMode::Cancel, &turn(1000)).is_err());
    assert_eq!(fake.stops.load(Ordering::SeqCst), 1);
    assert_eq!(fake.close_count(), 0);
    fake.end_pipes();
}

#[test]
fn edge_stuck_stdin_write_is_bounded() {
    let rig = rig();
    let control = ask(&rig, "slow-write", JsonValue::Null, RequestBound::Default);
    wait_lines(&rig, 1);
    rig.fake.send_out(&reply("1", "true"));
    assert!(matches!(control.join().unwrap(), Ok(JsonValue::Bool(true))));
    rig.fake.write_blocked.store(true, Ordering::SeqCst);
    let result = rig
        .chan
        .request("slow-write", &JsonValue::Null, &RequestBound::Finite(250));
    assert!(
        matches!(result, Err(error) if error.code == ErrorCode::IoError && reason(&error) == "write_failed")
    );
    assert_eq!(rig.fake.written().len(), 1);
    let again = rig
        .chan
        .request("again", &JsonValue::Null, &RequestBound::Finite(250));
    assert!(matches!(again, Err(error) if reason(&error) == "write_failed"));
    assert!(rig.chan.close(TreeCloseMode::Cancel, &turn(5_000)).is_ok());
}

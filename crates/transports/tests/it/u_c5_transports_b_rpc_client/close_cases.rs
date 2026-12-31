use super::*;

#[test]
fn edge_wait_exit_expired_deadline_errs() {
    let rig = rig();
    let expired = TurnDeadline {
        expires_at: Instant::now(),
        cleanup_budget: Duration::ZERO,
    };
    let waited = rig.chan.wait_exit(&expired);
    assert_eq!(
        waited.err().map(|e| reason(&e)),
        Some("timeout".to_string())
    );
    assert!(rig.chan.exit_status().is_none());
}

#[test]
fn edge_close_budget_is_capped_at_tree_kill_bound() {
    for (budget_ms, expected) in [(29_999_u64, 29_999_u64), (30_000, 30_000), (30_001, 30_000)] {
        let rig = rig();
        let deadline = TurnDeadline {
            expires_at: Instant::now() + Duration::from_secs(60),
            cleanup_budget: ms(budget_ms),
        };
        let closed = rig.chan.close(TreeCloseMode::Cancel, &deadline);
        assert!(closed.is_ok());
        assert_eq!(
            rig.fake.closes.lock().unwrap()[0].deadline.remaining_ms,
            expected
        );
    }
}

#[test]
fn edge_close_expired_deadline_floors_budget_at_one_ms() {
    let rig = rig();
    let expired = TurnDeadline {
        expires_at: Instant::now(),
        cleanup_budget: Duration::ZERO,
    };
    let closed = rig.chan.close(TreeCloseMode::Cancel, &expired);
    assert!(closed.is_ok());
    assert_eq!(rig.fake.closes.lock().unwrap()[0].deadline.remaining_ms, 1);
}

#[test]
fn edge_eof_and_dead_identity_report_exit() {
    let rig = rig();
    let pending = ask(&rig, "pending", JsonValue::Null, RequestBound::Default);
    wait_lines(&rig, 1);
    rig.fake.dead_on_check.store(true, Ordering::SeqCst);
    rig.fake.end_pipes();
    wait_for("confirmed exit", || rig.chan.exit_status().is_some());
    assert!(
        rig.chan.exit_status()
            == Some(RpcExit {
                exit_code: None,
                signal: None
            })
    );
    let result = pending.join().unwrap();
    assert!(matches!(result, Err(error) if reason(&error) == "process_exited"));
}

#[test]
fn edge_one_below_cap_line_accepted() {
    let rig = rig();
    let pending = ask(&rig, "cap", JsonValue::Null, RequestBound::Default);
    wait_lines(&rig, 1);
    feed_in_pieces(&rig, &padded_response(16_777_215));
    let answer = pending.join().unwrap();
    assert!(matches!(&answer, Ok(JsonValue::String(text)) if text.len() == 16_777_215 - 36));
    assert_eq!(rig.fake.close_count(), 0);
}

#[cfg(unix)]
#[test]
fn lease_release_with_lost_lock_keeps_record() {
    use wefton_foundation::core_error::JsonValue;
    let scratch = Scratch::new("release-lost");
    let service = service_for(&scratch.0, 60_000);
    let guard = service.take("lost-obj").expect("take lease");
    let record = record_path_for(&scratch.0, "lost-obj");
    let staged = std::fs::read(&record).expect("read taken record");
    stage_real_token_loss(&scratch.0, "lost-obj");
    let failed = match guard.release() {
        Err(error) => error,
        Ok(()) => panic!("release with a lost lock must fail"),
    };
    assert_eq!(
        failed.details.get("reason"),
        Some(&JsonValue::String("lock_ownership_lost".to_string()))
    );
    let kept = std::fs::read(&record).expect("record kept on failed release");
    assert_eq!(staged, kept, "a failed release must keep the record");
    assert!(
        matches!(service.liveness("lost-obj"), ObjectLiveness::Live { .. }),
        "kept record must stay live"
    );
    let refused = match service.take("lost-obj") {
        Err(error) => error,
        Ok(_) => panic!("take after a failed release must be refused"),
    };
    assert_eq!(
        refused.details.get("reason"),
        Some(&JsonValue::String("lease_live".to_string()))
    );
}

#[cfg(unix)]
#[test]
fn lease_heartbeat_with_lost_lock_keeps_record() {
    use wefton_foundation::core_error::JsonValue;
    let scratch = Scratch::new("heartbeat-lost");
    let service = service_for(&scratch.0, 60_000);
    let guard = service.take("hb-lost-obj").expect("take lease");
    let record = record_path_for(&scratch.0, "hb-lost-obj");
    let staged = std::fs::read(&record).expect("read taken record");
    stage_real_token_loss(&scratch.0, "hb-lost-obj");
    let failed = match guard.heartbeat() {
        Err(error) => error,
        Ok(()) => panic!("heartbeat with a lost lock must fail"),
    };
    assert_eq!(
        failed.details.get("reason"),
        Some(&JsonValue::String("lease_lock_lost".to_string()))
    );
    let kept = std::fs::read(&record).expect("record kept on failed heartbeat");
    assert_eq!(staged, kept, "a failed heartbeat must keep the record");
    drop(guard);
}

#[test]
fn lease_heartbeat_superseded_keeps_other_record() {
    use wefton_foundation::core_error::JsonValue;
    let scratch = Scratch::new("heartbeat-super");
    let service = service_for(&scratch.0, 60_000);
    let guard = service.take("hb-super-obj").expect("take lease");
    let record = record_path_for(&scratch.0, "hb-super-obj");
    let taken: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&record).expect("read taken record"))
            .expect("taken record parses");
    let mut other = taken.clone();
    other["nonce"] = serde_json::Value::String("other-writer-nonce".to_string());
    std::fs::write(
        &record,
        serde_json::to_vec(&other).expect("encode other record"),
    )
    .expect("stage other record");
    let staged = std::fs::read(&record).expect("read staged other record");
    let refused = match guard.heartbeat() {
        Err(error) => error,
        Ok(()) => panic!("superseded heartbeat must be refused"),
    };
    assert_eq!(
        refused.details.get("reason"),
        Some(&JsonValue::String("lease_superseded".to_string()))
    );
    let kept = std::fs::read(&record).expect("other record kept");
    assert_eq!(
        staged, kept,
        "a superseded heartbeat must keep the other record"
    );
    drop(guard);
}

#[test]
fn lease_release_superseded_keeps_other_record() {
    use wefton_foundation::core_error::JsonValue;
    let scratch = Scratch::new("release-super");
    let service = service_for(&scratch.0, 60_000);
    let guard = service.take("rel-super-obj").expect("take lease");
    let record = record_path_for(&scratch.0, "rel-super-obj");
    let taken: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&record).expect("read taken record"))
            .expect("taken record parses");
    let mut other = taken.clone();
    other["nonce"] = serde_json::Value::String("other-writer-nonce".to_string());
    std::fs::write(
        &record,
        serde_json::to_vec(&other).expect("encode other record"),
    )
    .expect("stage other record");
    let staged = std::fs::read(&record).expect("read staged other record");
    let refused = match guard.release() {
        Err(error) => error,
        Ok(()) => panic!("superseded release must be refused"),
    };
    assert_eq!(
        refused.details.get("reason"),
        Some(&JsonValue::String("lease_superseded".to_string()))
    );
    let kept = std::fs::read(&record).expect("other record kept");
    assert_eq!(
        staged, kept,
        "a superseded release must keep the other record"
    );
}

#[test]
fn lease_release_unreadable_keeps_record() {
    use wefton_foundation::core_error::JsonValue;
    let scratch = Scratch::new("release-unreadable");
    let service = service_for(&scratch.0, 60_000);
    let guard = service.take("unread-obj").expect("take lease");
    let record = record_path_for(&scratch.0, "unread-obj");
    std::fs::remove_file(&record).expect("remove record for unreadable staging");
    std::fs::create_dir(&record).expect("stage directory as record");
    let failed = match guard.release() {
        Err(error) => error,
        Ok(()) => panic!("release of an unreadable record must fail"),
    };
    assert_eq!(
        failed.details.get("reason"),
        Some(&JsonValue::String("lease_unreadable".to_string()))
    );
    assert!(record.is_dir(), "unreadable record must be kept");
}

#[test]
fn lease_release_corrupt_keeps_record() {
    use wefton_foundation::core_error::JsonValue;
    let scratch = Scratch::new("release-corrupt");
    let service = service_for(&scratch.0, 60_000);
    let guard = service.take("corrupt-rel-obj").expect("take lease");
    let record = record_path_for(&scratch.0, "corrupt-rel-obj");
    std::fs::write(&record, b"{ torn json").expect("stage corrupt record");
    let failed = match guard.release() {
        Err(error) => error,
        Ok(()) => panic!("release of a corrupt record must fail"),
    };
    assert_eq!(
        failed.details.get("reason"),
        Some(&JsonValue::String("lease_corrupt".to_string()))
    );
    assert_eq!(
        std::fs::read(&record).expect("corrupt record kept"),
        b"{ torn json",
        "a corrupt record must be kept byte-identical"
    );
}

#[test]
fn lease_take_released_verifiable_succeeds() {
    let scratch = Scratch::new("take-released");
    let service = service_for(&scratch.0, 60_000);
    let pid = std::process::id();
    let started = wefton_process::process_identity::query_process_start_time(pid)
        .expect("current process must have a readable start time");
    std::fs::write(
        record_path_for(&scratch.0, "released-obj"),
        released_record_json(pid, Some(millis_of(started)), now_ms(), 60_000, now_ms()),
    )
    .expect("stage released record");
    assert!(matches!(
        service.liveness("released-obj"),
        ObjectLiveness::Dead
    ));
    let guard = service
        .take("released-obj")
        .expect("take on a verifiable released marker must succeed");
    assert!(matches!(
        service.liveness("released-obj"),
        ObjectLiveness::Live { .. }
    ));
    guard.release().expect("release retaken lease");
}

#[test]
fn lease_take_released_but_corrupt_refused() {
    use wefton_foundation::core_error::JsonValue;
    let scratch = Scratch::new("take-released-corrupt");
    let service = service_for(&scratch.0, 60_000);
    let staged: &[u8] = b"{\"version\":1,\"released_at_ms\":123,\"pid\":";
    std::fs::write(record_path_for(&scratch.0, "rel-corrupt-obj"), staged)
        .expect("stage corrupt released record");
    let refused = match service.take("rel-corrupt-obj") {
        Err(error) => error,
        Ok(_) => panic!("take of a corrupt released record must be refused"),
    };
    assert_eq!(
        refused.details.get("reason"),
        Some(&JsonValue::String("lease_corrupt".to_string()))
    );
    assert_eq!(
        std::fs::read(record_path_for(&scratch.0, "rel-corrupt-obj")).expect("corrupt kept"),
        staged,
        "a refused take must keep the corrupt record"
    );
}

#[test]
fn lease_take_released_but_unreadable_refused() {
    use wefton_foundation::core_error::JsonValue;
    let scratch = Scratch::new("take-released-unreadable");
    let service = service_for(&scratch.0, 60_000);
    std::fs::create_dir(record_path_for(&scratch.0, "rel-unread-obj"))
        .expect("stage directory as record");
    let refused = match service.take("rel-unread-obj") {
        Err(error) => error,
        Ok(_) => panic!("take of an unreadable released record must be refused"),
    };
    assert_eq!(
        refused.details.get("reason"),
        Some(&JsonValue::String("lease_unreadable".to_string()))
    );
    assert!(
        record_path_for(&scratch.0, "rel-unread-obj").is_dir(),
        "unreadable record must be kept"
    );
}

#[test]
fn lease_reaper_deletes_released_record() {
    let scratch = Scratch::new("reap-released");
    let service = service_for(&scratch.0, 60_000);
    let guard = service.take("reap-rel-obj").expect("take lease");
    guard.release().expect("release lease");
    let outcome = service
        .retire_stale_lease_record("reap-rel-obj")
        .expect("reap released record");
    assert_eq!(outcome, StaleLeaseRetire::Removed);
    assert!(
        !record_path_for(&scratch.0, "reap-rel-obj").exists(),
        "reaper must delete the released record"
    );
}

#[test]
fn lease_reaper_deletes_conclusively_dead_record() {
    let scratch = Scratch::new("reap-dead");
    let service = service_for(&scratch.0, 60_000);
    std::fs::write(
        record_path_for(&scratch.0, "reap-dead-obj"),
        stale_record_json(4_000_000_000, None),
    )
    .expect("stage dead record");
    let outcome = service
        .retire_stale_lease_record("reap-dead-obj")
        .expect("reap dead record");
    assert_eq!(outcome, StaleLeaseRetire::Removed);
    assert!(
        !record_path_for(&scratch.0, "reap-dead-obj").exists(),
        "reaper must delete the dead record"
    );
}

#[test]
fn lease_reaper_skips_unreadable_record() {
    let scratch = Scratch::new("reap-unreadable");
    let service = service_for(&scratch.0, 60_000);
    std::fs::create_dir(record_path_for(&scratch.0, "reap-unread-obj"))
        .expect("stage directory as record");
    let outcome = service
        .retire_stale_lease_record("reap-unread-obj")
        .expect("reap unreadable record");
    assert_eq!(
        outcome,
        StaleLeaseRetire::Skipped {
            reason: "lease_unreadable".to_string()
        }
    );
    assert!(
        record_path_for(&scratch.0, "reap-unread-obj").is_dir(),
        "unreadable record must be kept"
    );
}

#[test]
fn lease_reaper_skips_corrupt_record() {
    let scratch = Scratch::new("reap-corrupt");
    let service = service_for(&scratch.0, 60_000);
    std::fs::write(
        record_path_for(&scratch.0, "reap-corrupt-obj"),
        b"{ torn json",
    )
    .expect("stage corrupt record");
    let outcome = service
        .retire_stale_lease_record("reap-corrupt-obj")
        .expect("reap corrupt record");
    assert_eq!(
        outcome,
        StaleLeaseRetire::Skipped {
            reason: "lease_corrupt".to_string()
        }
    );
    assert_eq!(
        std::fs::read(record_path_for(&scratch.0, "reap-corrupt-obj")).expect("corrupt kept"),
        b"{ torn json",
        "corrupt record must be kept"
    );
}

#[test]
fn lease_reaper_skips_live_locked_record() {
    if child_mode().as_deref() == Some("take-and-wait") {
        child_take_and_wait();
        return;
    }
    let scratch = Scratch::new("reap-locked");
    let service = service_for(&scratch.0, 60_000);
    let mut child = spawn_child(
        "lease_reaper_skips_live_locked_record",
        "take-and-wait",
        &scratch.0,
        "reap-locked-obj",
        60_000,
    );
    wait_for_file(&scratch.0.join("held-reap-locked-obj"), "child lease hold");
    let outcome = service
        .retire_stale_lease_record("reap-locked-obj")
        .expect("reap live-locked record");
    assert_eq!(
        outcome,
        StaleLeaseRetire::Skipped {
            reason: "lock_held".to_string()
        }
    );
    assert!(
        record_path_for(&scratch.0, "reap-locked-obj").exists(),
        "live-locked record must be kept"
    );
    child.0.kill().expect("kill child");
    child.0.wait().expect("wait for child");
}

#[test]
fn lease_reaper_skips_heartbeat_unexpired_record() {
    let scratch = Scratch::new("reap-heartbeat");
    let service = service_for(&scratch.0, 60_000);
    std::fs::write(
        record_path_for(&scratch.0, "reap-hb-obj"),
        record_json(4_000_000_000, None, now_ms(), 60_000),
    )
    .expect("stage fresh-heartbeat record");
    let outcome = service
        .retire_stale_lease_record("reap-hb-obj")
        .expect("reap fresh-heartbeat record");
    assert_eq!(
        outcome,
        StaleLeaseRetire::Skipped {
            reason: "heartbeat_unexpired".to_string()
        }
    );
    assert!(
        record_path_for(&scratch.0, "reap-hb-obj").exists(),
        "fresh-heartbeat record must be kept"
    );
}

#[test]
fn lease_reaper_skips_owner_alive_record() {
    let scratch = Scratch::new("reap-owner-alive");
    let service = service_for(&scratch.0, 60_000);
    let pid = std::process::id();
    let started = wefton_process::process_identity::query_process_start_time(pid)
        .expect("current process must have a readable start time");
    std::fs::write(
        record_path_for(&scratch.0, "reap-alive-obj"),
        stale_record_json(pid, Some(millis_of(started))),
    )
    .expect("stage live-owner record");
    let outcome = service
        .retire_stale_lease_record("reap-alive-obj")
        .expect("reap live-owner record");
    assert_eq!(
        outcome,
        StaleLeaseRetire::Skipped {
            reason: "owner_alive".to_string()
        }
    );
    assert!(
        record_path_for(&scratch.0, "reap-alive-obj").exists(),
        "live-owner record must be kept"
    );
}

#[test]
fn lease_reaper_skips_owner_unconfirmed_record() {
    let scratch = Scratch::new("reap-unconfirmed");
    let service = service_for(&scratch.0, 60_000);
    let live_pid = std::process::id();
    assert!(wefton_process::process_identity::process_exists(live_pid));
    std::fs::write(
        record_path_for(&scratch.0, "reap-unknown-obj"),
        stale_record_json(live_pid, None),
    )
    .expect("stage unconfirmed-owner record");
    let outcome = service
        .retire_stale_lease_record("reap-unknown-obj")
        .expect("reap unconfirmed-owner record");
    assert_eq!(
        outcome,
        StaleLeaseRetire::Skipped {
            reason: "owner_unconfirmed".to_string()
        }
    );
    assert!(
        record_path_for(&scratch.0, "reap-unknown-obj").exists(),
        "unconfirmed-owner record must be kept"
    );
}

#[test]
fn lease_take_conclusively_dead_replaces_record() {
    let scratch = Scratch::new("take-dead");
    let service = service_for(&scratch.0, 60_000);
    std::fs::write(
        record_path_for(&scratch.0, "dead-obj"),
        stale_record_json(4_000_000_000, None),
    )
    .expect("stage dead record");
    let guard = service
        .take("dead-obj")
        .expect("take on a conclusively dead record must succeed");
    assert!(matches!(
        service.liveness("dead-obj"),
        ObjectLiveness::Live { .. }
    ));
    guard.release().expect("release retaken lease");
}

#[test]
fn lease_take_owner_alive_refused_keeps_record() {
    use wefton_foundation::core_error::JsonValue;
    let scratch = Scratch::new("take-alive");
    let service = service_for(&scratch.0, 60_000);
    let pid = std::process::id();
    let started = wefton_process::process_identity::query_process_start_time(pid)
        .expect("current process must have a readable start time");
    std::fs::write(
        record_path_for(&scratch.0, "alive-obj"),
        stale_record_json(pid, Some(millis_of(started))),
    )
    .expect("stage live-owner record");
    let staged = std::fs::read(record_path_for(&scratch.0, "alive-obj")).expect("read staged");
    let refused = match service.take("alive-obj") {
        Err(error) => error,
        Ok(_) => panic!("take of a lease with a live owner must be refused"),
    };
    assert_eq!(
        refused.details.get("reason"),
        Some(&JsonValue::String("lease_live".to_string()))
    );
    assert_eq!(
        std::fs::read(record_path_for(&scratch.0, "alive-obj")).expect("live record kept"),
        staged,
        "a refused take must keep the live-owner record"
    );
}

#[test]
fn lease_release_missing_record_unlocks_and_retakes() {
    let scratch = Scratch::new("release-missing");
    let service = service_for(&scratch.0, 60_000);
    let guard = service.take("missing-rel-obj").expect("take lease");
    std::fs::remove_file(record_path_for(&scratch.0, "missing-rel-obj"))
        .expect("remove record before release");
    guard
        .release()
        .expect("release with a missing record must unlock cleanly");
    let guard = service
        .take("missing-rel-obj")
        .expect("retake after missing-record release");
    guard.release().expect("release retaken lease");
}

#[test]
fn lease_reaper_skips_missing_record() {
    let scratch = Scratch::new("reap-missing");
    let service = service_for(&scratch.0, 60_000);
    let outcome = service
        .retire_stale_lease_record("reap-missing-obj")
        .expect("reap missing record");
    assert_eq!(
        outcome,
        StaleLeaseRetire::Skipped {
            reason: "no_lease_record".to_string()
        }
    );
}

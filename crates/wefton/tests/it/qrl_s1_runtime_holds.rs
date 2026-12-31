use std::time::Duration;
use wefton_state_ports::store::StatePorts;
use wefton_storage::{
    st_audit_log::{AuditLogOptions, open_audit_log},
    st_store::{FileStoreOptions, StorageStatePorts, open_file_store, storage_state_ports},
};
use wefton_usage::runtime_holds::{self, HoldKind, RuntimeHold};

fn open(path: &std::path::Path) -> StorageStatePorts {
    std::fs::create_dir_all(path).unwrap();
    let path = path.canonicalize().unwrap();
    std::fs::create_dir_all(path.join("locks")).unwrap();
    storage_state_ports(
        open_file_store(FileStoreOptions {
            dir: path.clone(),
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 0,
        }),
        open_audit_log(AuditLogOptions {
            file: path.join("audit.log"),
            lock_timeout: Duration::from_secs(10),
            max_segment_bytes: 4096,
        }),
        Box::new(wefton_host_state::fs_boundary::host_filesystem_adapter(&path).unwrap()),
        Box::new(wefton_host_state::signin_store::host_credential_store(&path, vec![]).unwrap()),
    )
}
fn relay(
    state: &StorageStatePorts,
    root: &std::path::Path,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let mut budget = wefton_state_ports::audit::AuditRelayBudget {
        max_clear_attempts: 10,
        max_rows: 10,
        max_steps: 100,
        max_elapsed: Duration::from_secs(10),
        rows_used: 0,
        steps_used: 0,
        cleared: 0,
        last_elapsed: Duration::ZERO,
    };
    wefton_state_ports::audit::relay_audit_obligations(
        state,
        &root
            .canonicalize()
            .unwrap()
            .join("locks/audit-obligations.lock"),
        None,
        &wefton_foundation::redact::held_value_registry(),
        &mut budget,
        &|| Duration::ZERO,
    )
}
fn hold(kind: HoldKind) -> RuntimeHold {
    RuntimeHold {
        key: wefton_usage::runtime_holds::HoldKey::new("codex", "default").unwrap(),
        set_at: 10,
        reason: "provider limit".into(),
        kind,
        notice_sent: false,
    }
}
#[test]
fn roundtrip_restart_notice_and_expiry() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("pool 空間");
    let expected = hold(HoldKind::Rate {
        attempt: 2,
        next_eligible: 30,
        retry_after: Some(25),
    });
    let db = open(&path);
    let mut flush = || relay(&db, &path);
    assert!(runtime_holds::set(db.store(), expected.clone(), "system", &mut flush).unwrap());
    assert_eq!(
        runtime_holds::load(
            db.store(),
            &wefton_usage::runtime_holds::HoldKey::new("codex", "default").unwrap(),
            11,
            &mut flush
        )
        .unwrap(),
        Some(expected.clone())
    );
    assert!(
        runtime_holds::claim_notice(
            db.store(),
            &wefton_usage::runtime_holds::HoldKey::new("codex", "default").unwrap(),
            11,
            &mut flush
        )
        .unwrap()
    );
    drop(db);
    let reopened = open(&path);
    let mut flush = || relay(&reopened, &path);
    let mut noticed = expected;
    noticed.notice_sent = true;
    assert_eq!(
        runtime_holds::load(
            reopened.store(),
            &wefton_usage::runtime_holds::HoldKey::new("codex", "default").unwrap(),
            29,
            &mut flush
        )
        .unwrap(),
        Some(noticed)
    );
    assert!(
        !runtime_holds::claim_notice(
            reopened.store(),
            &wefton_usage::runtime_holds::HoldKey::new("codex", "default").unwrap(),
            29,
            &mut flush
        )
        .unwrap()
    );
    assert_eq!(
        runtime_holds::load(
            reopened.store(),
            &wefton_usage::runtime_holds::HoldKey::new("codex", "default").unwrap(),
            30,
            &mut flush
        )
        .unwrap(),
        None
    );
    assert_eq!(
        runtime_holds::load(
            reopened.store(),
            &wefton_usage::runtime_holds::HoldKey::new("codex", "default").unwrap(),
            31,
            &mut flush
        )
        .unwrap(),
        None
    );
    assert_eq!(
        runtime_holds::next_rate_attempt(
            reopened.store(),
            &wefton_usage::runtime_holds::HoldKey::new("codex", "default").unwrap()
        )
        .unwrap(),
        3
    );
    assert!(
        !runtime_holds::clear(
            reopened.store(),
            &wefton_usage::runtime_holds::HoldKey::new("codex", "default")
                .unwrap()
                .seat_pool(),
            31,
            "human:test",
            false,
            false,
            &mut flush
        )
        .unwrap()
    );
    assert_eq!(
        runtime_holds::next_rate_attempt(
            reopened.store(),
            &wefton_usage::runtime_holds::HoldKey::new("codex", "default").unwrap()
        )
        .unwrap(),
        1
    );
    let events = reopened.audit().read_since(0, &mut |_| {}).unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].action, "runtime_hold.set");
    assert_eq!(events[1].action, "runtime_hold.expire");
    let wefton_foundation::core_error::JsonValue::Object(data) = &events[1].data else {
        panic!("expected audit data");
    };
    assert_eq!(
        data["class"],
        wefton_foundation::core_error::JsonValue::String("rate".into())
    );
    assert_eq!(
        data["pool"],
        wefton_foundation::core_error::JsonValue::String("codex".into())
    );
}
#[test]
fn unknown_reset_survives_and_requires_human_clear() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(dir.path());
    let mut flush = || relay(&db, dir.path());
    let expected = hold(HoldKind::Quota { reset_at: None });
    assert!(runtime_holds::set(db.store(), expected.clone(), "system", &mut flush).unwrap());
    drop(db);
    let db = open(dir.path());
    let mut flush = || relay(&db, dir.path());
    assert_eq!(
        runtime_holds::load(
            db.store(),
            &wefton_usage::runtime_holds::HoldKey::new("codex", "default").unwrap(),
            u64::MAX,
            &mut flush
        )
        .unwrap(),
        Some(expected)
    );
    assert!(
        runtime_holds::clear(
            db.store(),
            &wefton_usage::runtime_holds::HoldKey::new("codex", "default")
                .unwrap()
                .seat_pool(),
            50,
            "agent:one",
            false,
            false,
            &mut flush
        )
        .is_err()
    );
    assert!(
        runtime_holds::clear(
            db.store(),
            &wefton_usage::runtime_holds::HoldKey::new("codex", "default")
                .unwrap()
                .seat_pool(),
            50,
            "human:one",
            false,
            false,
            &mut flush
        )
        .unwrap()
    );
    assert_eq!(
        runtime_holds::load(
            db.store(),
            &wefton_usage::runtime_holds::HoldKey::new("codex", "default").unwrap(),
            51,
            &mut flush
        )
        .unwrap(),
        None
    );
    assert_eq!(db.audit().read_since(0, &mut |_| {}).unwrap().len(), 2);
}
#[test]
fn quota_expiry_and_new_episode() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(dir.path());
    let mut flush = || relay(&db, dir.path());
    let mut item = hold(HoldKind::Quota { reset_at: Some(30) });
    assert!(runtime_holds::set(db.store(), item.clone(), "system", &mut flush).unwrap());
    assert!(
        runtime_holds::claim_notice(
            db.store(),
            &wefton_usage::runtime_holds::HoldKey::new("codex", "default").unwrap(),
            11,
            &mut flush
        )
        .unwrap()
    );
    assert!(!runtime_holds::set(db.store(), item.clone(), "system", &mut flush).unwrap());
    item.set_at = 30;
    item.kind = HoldKind::Quota { reset_at: None };
    assert!(runtime_holds::set(db.store(), item, "system", &mut flush).unwrap());
    assert!(
        runtime_holds::claim_notice(
            db.store(),
            &wefton_usage::runtime_holds::HoldKey::new("codex", "default").unwrap(),
            30,
            &mut flush
        )
        .unwrap()
    );
    assert_eq!(db.audit().read_since(0, &mut |_| {}).unwrap().len(), 3);
}

#[test]
fn restore_all_keeps_other_pool_and_honors_retry_after() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(dir.path());
    let mut flush = || relay(&db, dir.path());
    let mut rate = hold(HoldKind::Rate {
        attempt: 3,
        next_eligible: 20,
        retry_after: Some(40),
    });
    assert!(runtime_holds::set(db.store(), rate.clone(), "system", &mut flush).unwrap());
    rate.key = wefton_usage::runtime_holds::HoldKey::new("other", "default").unwrap();
    rate.kind = HoldKind::Quota { reset_at: None };
    assert!(runtime_holds::set(db.store(), rate.clone(), "system", &mut flush).unwrap());
    assert!(
        !runtime_holds::clear(
            db.store(),
            &wefton_usage::runtime_holds::HoldKey::new("codex", "default")
                .unwrap()
                .seat_pool(),
            30,
            "system",
            true,
            false,
            &mut flush
        )
        .unwrap()
    );
    drop(db);
    let db = open(dir.path());
    let mut flush = || relay(&db, dir.path());
    assert_eq!(
        runtime_holds::load_all(db.store(), 30, &mut flush)
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        runtime_holds::load_all(db.store(), 40, &mut flush).unwrap(),
        vec![rate]
    );
}

#[test]
fn admission_and_failure_survive_restart() {
    use wefton_session_rules::runtime_failure::{FailureClass, TurnFailure};
    use wefton_sessions::runtime_pool_holds::{admit, failure};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("admission 空間");
    let db = open(&path);
    let mut flush = || relay(&db, &path);
    let quota = TurnFailure {
        class: FailureClass::QuotaExhausted,
        inferred: false,
        reset_after_ms: None,
        retry_after_ms: None,
    };
    assert!(
        failure(
            db.store(),
            &wefton_contracts::model_ids::SeatPool::new("codex", None, None, None),
            10,
            &quota,
            1,
            1000,
            0.5,
            &mut flush
        )
        .unwrap()
    );
    assert!(
        !failure(
            db.store(),
            &wefton_contracts::model_ids::SeatPool::new("codex", None, None, None),
            11,
            &quota,
            1,
            1000,
            0.5,
            &mut flush
        )
        .unwrap()
    );
    assert!(
        admit(
            db.store(),
            &wefton_usage::runtime_holds::HoldKey::new("other", "default")
                .unwrap()
                .seat_pool(),
            11,
            &mut flush
        )
        .is_ok()
    );
    drop(db);
    let db = open(&path);
    let mut flush = || relay(&db, &path);
    let error = admit(
        db.store(),
        &wefton_usage::runtime_holds::HoldKey::new("codex", "default")
            .unwrap()
            .seat_pool(),
        100,
        &mut flush,
    )
    .unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "runtime_quota_held".into()
        ))
    );
    // The hold always has an end: without a known reset it ends at
    // the next live reading or after the ordinary cap.
    assert_eq!(
        error.details.get("next_eligible_ms"),
        Some(&wefton_foundation::core_error::JsonValue::Number(
            wefton_foundation::core_error::JsonNumber::Unsigned(
                10 + wefton_session_rules::runtime_failure::QUOTA_HOLD_END_CAP_MS
            )
        ))
    );
    assert!(
        runtime_holds::clear(
            db.store(),
            &wefton_usage::runtime_holds::HoldKey::new("codex", "default")
                .unwrap()
                .seat_pool(),
            100,
            "human:test",
            false,
            false,
            &mut flush
        )
        .unwrap()
    );
    let rate = TurnFailure {
        class: FailureClass::RateLimited,
        inferred: false,
        reset_after_ms: None,
        retry_after_ms: Some(5000),
    };
    assert!(
        failure(
            db.store(),
            &wefton_contracts::model_ids::SeatPool::new("codex", None, None, None),
            100,
            &rate,
            1,
            1000,
            0.5,
            &mut flush
        )
        .unwrap()
    );
    drop(db);
    let db = open(&path);
    let mut flush = || relay(&db, &path);
    let error = admit(
        db.store(),
        &wefton_usage::runtime_holds::HoldKey::new("codex", "default")
            .unwrap()
            .seat_pool(),
        5099,
        &mut flush,
    )
    .unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "runtime_rate_held".into()
        ))
    );
    let advance = TurnFailure {
        class: FailureClass::RateLimited,
        inferred: false,
        reset_after_ms: None,
        retry_after_ms: Some(8000),
    };
    assert!(
        !failure(
            db.store(),
            &wefton_contracts::model_ids::SeatPool::new("codex", None, None, None),
            200,
            &advance,
            2,
            1000,
            0.5,
            &mut flush
        )
        .unwrap()
    );
    assert!(
        admit(
            db.store(),
            &wefton_usage::runtime_holds::HoldKey::new("codex", "default")
                .unwrap()
                .seat_pool(),
            8199,
            &mut flush
        )
        .is_err()
    );
    assert!(
        admit(
            db.store(),
            &wefton_usage::runtime_holds::HoldKey::new("codex", "default")
                .unwrap()
                .seat_pool(),
            8200,
            &mut flush
        )
        .is_ok()
    );
    let known = TurnFailure {
        class: FailureClass::QuotaExhausted,
        inferred: false,
        reset_after_ms: Some(300),
        retry_after_ms: None,
    };
    assert!(
        failure(
            db.store(),
            &wefton_contracts::model_ids::SeatPool::new("codex", None, None, None),
            9000,
            &known,
            1,
            1000,
            0.5,
            &mut flush
        )
        .unwrap()
    );
    assert!(
        admit(
            db.store(),
            &wefton_usage::runtime_holds::HoldKey::new("codex", "default")
                .unwrap()
                .seat_pool(),
            9299,
            &mut flush
        )
        .is_err()
    );
    assert!(
        admit(
            db.store(),
            &wefton_usage::runtime_holds::HoldKey::new("codex", "default")
                .unwrap()
                .seat_pool(),
            9300,
            &mut flush
        )
        .is_ok()
    );
}

#[test]
fn quota_supersedes_rate_with_both_audit_events() {
    use wefton_session_rules::runtime_failure::{FailureClass, TurnFailure};
    use wefton_sessions::runtime_pool_holds::failure;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("transition 空間");
    let db = open(&path);
    let mut flush = || relay(&db, &path);
    let rate = TurnFailure {
        class: FailureClass::RateLimited,
        inferred: false,
        reset_after_ms: None,
        retry_after_ms: Some(5000),
    };
    let quota = TurnFailure {
        class: FailureClass::QuotaExhausted,
        inferred: false,
        reset_after_ms: None,
        retry_after_ms: None,
    };
    assert!(
        failure(
            db.store(),
            &wefton_contracts::model_ids::SeatPool::new("codex", None, None, None),
            10,
            &rate,
            1,
            1000,
            0.5,
            &mut flush
        )
        .unwrap()
    );
    assert!(
        failure(
            db.store(),
            &wefton_contracts::model_ids::SeatPool::new("codex", None, None, None),
            20,
            &quota,
            1,
            1000,
            0.5,
            &mut flush
        )
        .unwrap()
    );
    drop(db);
    let db = open(&path);
    let mut flush = || relay(&db, &path);
    assert!(matches!(
        runtime_holds::load(
            db.store(),
            &wefton_usage::runtime_holds::HoldKey::new("codex", "default").unwrap(),
            30,
            &mut flush
        )
        .unwrap()
        .unwrap()
        .kind,
        HoldKind::Quota {
            reset_at: Some(300020)
        }
    ));
    assert_eq!(db.audit().read_since(0, &mut |_| {}).unwrap().len(), 3);
}

#[test]
fn status_and_fresh_authoritative_clear_preserve_scope_and_audit() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("status 空間");
    let db = open(&path);
    let mut flush = || relay(&db, &path);
    assert!(
        runtime_holds::set(
            db.store(),
            hold(HoldKind::Quota { reset_at: None }),
            "system",
            &mut flush
        )
        .unwrap()
    );
    let mut rate = hold(HoldKind::Rate {
        attempt: 1,
        next_eligible: 50,
        retry_after: None,
    });
    rate.key = wefton_usage::runtime_holds::HoldKey::new("other", "default").unwrap();
    assert!(runtime_holds::set(db.store(), rate, "system", &mut flush).unwrap());
    let status = wefton_sessions::runtime_pool_holds::status(db.store(), 11, &mut flush).unwrap();
    assert_eq!(status.quota.len(), 1);
    assert_eq!(status.quota[0].pool(), "codex");
    assert_eq!(status.rate.len(), 1);
    assert_eq!(status.rate[0].pool(), "other");
    assert!(
        !runtime_holds::clear_after_reading(
            db.store(),
            &wefton_usage::runtime_holds::HoldKey::new("codex", "default")
                .unwrap()
                .seat_pool(),
            10,
            &mut flush
        )
        .unwrap()
    );
    assert!(
        !runtime_holds::clear_after_reading(
            db.store(),
            &wefton_usage::runtime_holds::HoldKey::new("other", "default")
                .unwrap()
                .seat_pool(),
            20,
            &mut flush
        )
        .unwrap()
    );
    assert!(
        runtime_holds::clear_after_reading(
            db.store(),
            &wefton_usage::runtime_holds::HoldKey::new("codex", "default")
                .unwrap()
                .seat_pool(),
            20,
            &mut flush
        )
        .unwrap()
    );
    let status = wefton_sessions::runtime_pool_holds::status(db.store(), 50, &mut flush).unwrap();
    assert!(status.quota.is_empty() && status.rate.is_empty());
    let events = db.audit().read_since(0, &mut |_| {}).unwrap();
    assert!(
        events
            .iter()
            .any(|event| event.action == "runtime_hold.clear")
    );
    assert!(
        events
            .iter()
            .any(|event| event.action == "runtime_hold.expire")
    );
}

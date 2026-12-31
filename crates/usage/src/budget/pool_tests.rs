use crate::budget::BudgetLedger;
use crate::budget::pool_ledger::POOL_TURNS_COLLECTION;
use crate::budget::{
    BudgetConfig, BudgetLimits, BudgetOnExceed, PoolAdmissionMode, PoolAdmissionSpec,
    TurnReservationRequest, budget_ledger, count_pool_turns_since_utc_midnight,
    refund_start_failure, reserve_turn, with_pending_pool_spec,
};
use std::collections::BTreeMap;
use std::sync::{Arc, Barrier};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_foundation::core_error::ErrorCode;
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::store::InsertRecord;
use wefton_state_ports::store::{StatePorts, StorePort};
use wefton_storage::{
    st_audit_log::{AuditLogOptions, open_audit_log},
    st_store::{FileStoreOptions, open_file_store, storage_state_ports},
};

const PROJ_A: &str = "proj_00000000000000000000000000000001";
const PROJ_B: &str = "proj_00000000000000000000000000000002";
const PROJ_C: &str = "proj_00000000000000000000000000000003";
const PROJ_D: &str = "proj_00000000000000000000000000000004";

fn real_sqlite_ledger(root: &std::path::Path) -> (BudgetLedger, Arc<dyn StatePorts>) {
    let global = open_file_store(FileStoreOptions {
        dir: root.into(),
        lock_timeout: Duration::from_secs(5),
        max_cache_bytes: 0,
    });
    use wefton_state_ports::filesystem::{AcquisitionRequest, FilesystemPort};
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(root).unwrap();
    let pin = fs.checked_path(root, false).unwrap();
    let boundary = fs
        .acquire(&AcquisitionRequest {
            registered_source: root.into(),
            authorized_identity: pin.identity().unwrap(),
        })
        .unwrap();
    boundary
        .create_private_directory(std::path::Path::new("projects"))
        .unwrap();
    for pid in [PROJ_A, PROJ_B, PROJ_C, PROJ_D] {
        let path = std::path::Path::new("projects").join(pid);
        boundary.create_private_directory(&path).unwrap();
        boundary
            .create_private_directory(&path.join("locks"))
            .unwrap();
        global
            .insert(
                "projects",
                &InsertRecord {
                    id: pid.into(),
                    fields: BTreeMap::new(),
                },
            )
            .unwrap();
    }
    let audit = open_audit_log(AuditLogOptions {
        file: root.join("audit.jsonl"),
        lock_timeout: Duration::from_secs(5),
        max_segment_bytes: 100_000,
    });
    boundary.close().unwrap();
    pin.close().unwrap();
    let credentials = wefton_host_state::signin_store::host_credential_store(root, vec![]).unwrap();
    let ports: Arc<dyn StatePorts> = Arc::new(storage_state_ports(
        global,
        audit,
        Box::new(fs),
        Box::new(credentials),
    ));
    let (_, _, messages, _) =
        super::budget_fakes::fixture(super::budget_fakes::agents(vec![], None));
    let agents = Arc::new(super::budget_fakes::agents(vec![], None));
    let ledger = budget_ledger(ports.clone(), agents, messages);
    (ledger, ports)
}

fn req(project: &str, msg: &str, attempt: u32, now: SystemTime) -> TurnReservationRequest {
    TurnReservationRequest {
        project_id: project.into(),
        runtime_plugin_id: "openai.codex".into(),
        agent_id: "agent_1".into(),
        message_id: msg.into(),
        attempt,
        now,
    }
}

#[test]
fn refunded_attempt_is_terminal_and_next_request_succeeds() {
    let dir = tempfile::tempdir().unwrap();
    let (ledger, _) = real_sqlite_ledger(dir.path());
    let limits = BudgetLimits {
        runtimes: BTreeMap::from([(
            "openai.codex".into(),
            BudgetConfig {
                max_turns: 5,
                per_agent_max_turns: None,
                window_minutes: None,
            },
        )]),
        default: None,
        on_exceed: BudgetOnExceed::Hold,
    };
    let now = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let m1 = req(PROJ_A, "m1", 1, now);
    let r1 = reserve_turn(&ledger, &m1, &limits).unwrap();
    assert!(r1.ok);
    let rid1 = r1.reservation_id.expect("reservation id");
    assert!(refund_start_failure(&ledger, &m1, &rid1).unwrap());

    // Retrying the identical refunded attempt must be refused without corrupting history.
    let retry_err = reserve_turn(&ledger, &m1, &limits).unwrap_err();
    assert_eq!(retry_err.code, ErrorCode::Conflict);
    assert_eq!(
        retry_err.details.get("reason"),
        Some(&JsonValue::String("budget_attempt_refunded".into()))
    );

    // Next unrelated request and fresh attempt both succeed cleanly (no IntegrityFailure).
    let m2 = req(PROJ_A, "m2", 1, now);
    let r2 = reserve_turn(&ledger, &m2, &limits).unwrap();
    assert!(r2.ok);
    let m1_a2 = req(PROJ_A, "m1", 2, now);
    let r3 = reserve_turn(&ledger, &m1_a2, &limits).unwrap();
    assert!(r3.ok);
}

#[test]
fn shared_pool_counts_charges_and_refunds_across_projects_under_lock() {
    let dir = tempfile::tempdir().unwrap();
    let (ledger, ports) = real_sqlite_ledger(dir.path());
    let limits = BudgetLimits {
        runtimes: BTreeMap::new(),
        default: None,
        on_exceed: BudgetOnExceed::Hold,
    };
    let now = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let pool_key = "openai:acct1:pool";

    // 1. Live turn in proj_a counts toward proj_b's fallback daily_limit=1.
    let live_spec = PoolAdmissionSpec {
        pool_key: pool_key.into(),
        mode: PoolAdmissionMode::Live,
        decision: "live".into(),
        sample_id: None,
        sample_observed_at_ms: None,
        reset_at_ms: None,
        source_generation: None,
        next_probe_ms: None,
    };
    let fallback_spec = PoolAdmissionSpec {
        pool_key: pool_key.into(),
        mode: PoolAdmissionMode::Fallback { daily_limit: 1 },
        decision: "fallback".into(),
        sample_id: None,
        sample_observed_at_ms: None,
        reset_at_ms: None,
        source_generation: None,
        next_probe_ms: None,
    };
    let req_a = req(PROJ_A, "m_live", 1, now);
    let r_a = with_pending_pool_spec(Some(&live_spec), || reserve_turn(&ledger, &req_a, &limits))
        .unwrap();
    assert!(r_a.ok);
    let rid_a = r_a.reservation_id.expect("rid_a");

    // Privacy check: root pool row must not contain projectId, agentId, or messageId.
    let pool_row = ports
        .store()
        .get(POOL_TURNS_COLLECTION, &rid_a)
        .unwrap()
        .expect("pool row");
    assert!(!pool_row.fields.contains_key("projectId"));
    assert!(!pool_row.fields.contains_key("agentId"));
    assert!(!pool_row.fields.contains_key("messageId"));

    for (key, value) in [
        ("ts", "invalid"),
        ("poolKey", "wrong"),
        ("state", "unknown"),
    ] {
        ports
            .store()
            .update(POOL_TURNS_COLLECTION, &rid_a, None, &mut |r| {
                r.fields.insert(key.into(), JsonValue::String(value.into()));
                Ok(None)
            })
            .unwrap();
        let probe = req(PROJ_B, "corrupt", 1, now);
        assert_eq!(
            with_pending_pool_spec(Some(&fallback_spec), || reserve_turn(
                &ledger, &probe, &limits
            ))
            .unwrap_err()
            .code,
            ErrorCode::IntegrityFailure
        );
        ports
            .store()
            .update(POOL_TURNS_COLLECTION, &rid_a, None, &mut |r| {
                r.fields = pool_row.fields.clone();
                Ok(None)
            })
            .unwrap();
    }
    // Simulate a turn created by the previous version before root mirrors.
    ports
        .store()
        .delete(POOL_TURNS_COLLECTION, &rid_a, None)
        .unwrap();
    // proj_b in fallback sees used=1 >= daily_limit=1 and is blocked.
    let req_b = req(PROJ_B, "m_fb", 1, now);
    let r_b = with_pending_pool_spec(Some(&fallback_spec), || {
        reserve_turn(&ledger, &req_b, &limits)
    })
    .unwrap();
    assert!(!r_b.ok);
    assert_eq!(r_b.used, 1);
    assert_eq!(
        count_pool_turns_since_utc_midnight(&ledger, PROJ_B, "openai.codex", pool_key, now)
            .unwrap(),
        1
    );

    // Refunding proj_a frees the shared pool allowance.
    assert!(refund_start_failure(&ledger, &req_a, &rid_a).unwrap());
    assert_eq!(
        count_pool_turns_since_utc_midnight(&ledger, PROJ_B, "openai.codex", pool_key, now)
            .unwrap(),
        0
    );

    // 2. Concurrent race between proj_c and proj_d sharing daily_limit=1: exactly one wins.
    let barrier = Arc::new(Barrier::new(2));
    let l1 = ledger.clone();
    let l2 = ledger.clone();
    let b1 = barrier.clone();
    let b2 = barrier.clone();
    let lim1 = limits.clone();
    let lim2 = limits.clone();
    let spec1 = fallback_spec.clone();
    let spec2 = fallback_spec.clone();
    let t1 = std::thread::spawn(move || {
        b1.wait();
        with_pending_pool_spec(Some(&spec1), || {
            reserve_turn(&l1, &req(PROJ_C, "race_c", 1, now), &lim1)
        })
        .unwrap()
    });
    let t2 = std::thread::spawn(move || {
        b2.wait();
        with_pending_pool_spec(Some(&spec2), || {
            reserve_turn(&l2, &req(PROJ_D, "race_d", 1, now), &lim2)
        })
        .unwrap()
    });
    let o1 = t1.join().unwrap();
    let o2 = t2.join().unwrap();
    assert_eq!(
        usize::from(o1.ok) + usize::from(o2.ok),
        1,
        "exactly one project must win daily_limit=1 race: o1={o1:?} o2={o2:?}"
    );
}

#[test]
fn misbound_reservation_and_refund_hold_shared_admission() {
    for refund in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let (ledger, ports) = real_sqlite_ledger(root.path());
        let now = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let limits = BudgetLimits {
            runtimes: Default::default(),
            default: None,
            on_exceed: BudgetOnExceed::Hold,
        };
        let request = req(PROJ_A, "legacy", 1, now);
        let reserved = reserve_turn(&ledger, &request, &limits)
            .unwrap()
            .reservation_id
            .unwrap();
        if refund {
            refund_start_failure(&ledger, &request, &reserved).unwrap();
        }
        let spec = PoolAdmissionSpec {
            pool_key: "shared".into(),
            mode: PoolAdmissionMode::Fallback { daily_limit: 1 },
            decision: "fallback".into(),
            sample_id: None,
            sample_observed_at_ms: None,
            reset_at_ms: None,
            source_generation: None,
            next_probe_ms: None,
        };
        let store = ports.project_store(PROJ_A).unwrap();
        let row = store
            .list("budget_reservations", &|r| {
                r.fields.get("kind")
                    == Some(&JsonValue::String(
                        if refund { "refund" } else { "reservation" }.into(),
                    ))
            })
            .unwrap()
            .pop()
            .unwrap();
        store
            .update("budget_reservations", &row.id, None, &mut |r| {
                r.fields
                    .insert("projectId".into(), JsonValue::String(PROJ_C.into()));
                Ok(None)
            })
            .unwrap();
        let other = ports.project_store(PROJ_B).unwrap();
        let err = with_pending_pool_spec(Some(&spec), || {
            reserve_turn(&ledger, &req(PROJ_B, "new", 1, now), &limits)
        })
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::IntegrityFailure);
        assert!(
            other
                .list("budget_reservations", &|_| true)
                .unwrap()
                .is_empty()
        );
        assert!(
            ports
                .store()
                .list(POOL_TURNS_COLLECTION, &|_| true)
                .unwrap()
                .is_empty()
        );
    }
}

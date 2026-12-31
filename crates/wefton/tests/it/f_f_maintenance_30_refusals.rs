//! ACCEPTANCE:

#![cfg(target_os = "linux")]

pub(crate) mod f_f_maintenance_30_support;

use f_f_maintenance_30_support as support;
use std::sync::Arc;
use std::time::SystemTime;
use wefton_feature_ports::agents::AgentService;
use wefton_feature_ports::maintenance::MaintenanceService;
use wefton_feature_ports::projects::ProjectService;
use wefton_feature_ports::sessions::SessionService;
use wefton_maintenance::ops_retention_host::PruneTarget;
use wefton_state_ports::store::StatePorts;

#[test]
fn f30_doctor_live_refuses() {
    let fx = support::setup("f30_doctor_live_refuses");
    let before = support::snapshot(&fx.root);
    let projects: Arc<dyn ProjectService> = Arc::new(fx.handles.clone());
    let sessions: Arc<dyn SessionService> = Arc::new(fx.handles.clone());
    let agents: Vec<wefton_maintenance::ops_smoke::SmokeAgent> = Vec::new();
    let request = support::smoke_request();
    let result = wefton_maintenance::ops_doctor::run_doctor_live(
        projects.as_ref(),
        sessions.as_ref(),
        &agents,
        &request,
    );
    let error = result.expect_err("F30 f30_doctor_live_refuses: expected refusal");
    support::assert_refusal(
        &error,
        "doctor_live_not_in_first_release",
        "f30_doctor_live_refuses",
    );
    support::assert_unchanged(&before, &fx.root, "f30_doctor_live_refuses");
}

#[test]
fn f30_live_exit_refuses() {
    let fx = support::setup("f30_live_exit_refuses");
    let before = support::snapshot(&fx.root);
    let smoke: Vec<wefton_maintenance::ops_smoke::SmokeResult> = Vec::new();
    let result = wefton_maintenance::ops_doctor::live_exit_code(0, &smoke);
    let error = result.expect_err("F30 f30_live_exit_refuses: expected refusal");
    support::assert_refusal(
        &error,
        "doctor_live_exit_not_in_first_release",
        "f30_live_exit_refuses",
    );
    support::assert_unchanged(&before, &fx.root, "f30_live_exit_refuses");
}

fn record_setup_pass(
    fx: &support::Fixture,
    coord: &wefton_maintenance::ops_maintenance::MaintenanceCoordinator,
    now: std::time::SystemTime,
) {
    wefton_maintenance::ops_maintenance::run_scheduled_maintenance_pass(
        coord,
        &wefton_maintenance::ops_maintenance::MaintenancePassRequest {
            data_dir: fx.root.clone(),
            project_id: support::SCHEDULE_PROJECT.to_string(),
            actor: "system:maintenance".to_string(),
            apply_models: false,
            now,
        },
    )
    .expect("F30: setup scheduled pass runs");
}

#[test]
fn schedule_not_due_right_after_pass() {
    use wefton_feature_ports::maintenance::ScheduleOutcome;
    let fx = support::setup("schedule_not_due_right_after_pass");
    let now = Arc::new(std::sync::Mutex::new(SystemTime::now()));
    let coord = support::schedule_coordinator(&fx, now.clone());
    record_setup_pass(&fx, &coord, *now.lock().unwrap());
    assert_eq!(
        support::pass_count(&fx, support::SCHEDULE_PROJECT),
        1,
        "F30 schedule_not_due_right_after_pass: setup records one pass"
    );
    let before = support::snapshot(&fx.root);
    let outcome = coord
        .schedule_maintenance(support::SCHEDULE_PROJECT)
        .expect("F30 schedule_not_due_right_after_pass: due-check runs");
    assert_eq!(
        outcome.outcome,
        ScheduleOutcome::NotDue,
        "F30 schedule_not_due_right_after_pass: outcome"
    );
    assert!(
        outcome.last_pass_at.is_some(),
        "F30 schedule_not_due_right_after_pass: last pass time reported"
    );
    assert!(
        outcome.next_due_at.is_some(),
        "F30 schedule_not_due_right_after_pass: next due time reported"
    );
    assert!(
        outcome.pass.is_none(),
        "F30 schedule_not_due_right_after_pass: no pass result when not due"
    );
    support::assert_outcome_text(
        &outcome,
        "maintenance_not_due",
        "maintenance not due",
        "維護尚未到期",
        "schedule_not_due_right_after_pass",
    );
    support::assert_unchanged(&before, &fx.root, "schedule_not_due_right_after_pass");
    assert_eq!(
        support::pass_count(&fx, support::SCHEDULE_PROJECT),
        1,
        "F30 schedule_not_due_right_after_pass: no new pass record"
    );
}

#[test]
fn schedule_runs_one_pass_when_due() {
    use wefton_feature_ports::maintenance::ScheduleOutcome;
    let fx = support::setup("schedule_runs_one_pass_when_due");
    let now = Arc::new(std::sync::Mutex::new(SystemTime::now()));
    let coord = support::schedule_coordinator(&fx, now.clone());
    record_setup_pass(&fx, &coord, *now.lock().unwrap());
    *now.lock().unwrap() += std::time::Duration::from_secs(7 * 3_600);
    let before = support::pass_count(&fx, support::SCHEDULE_PROJECT);
    let outcome = coord
        .schedule_maintenance(support::SCHEDULE_PROJECT)
        .expect("F30 schedule_runs_one_pass_when_due: due-check runs");
    assert_eq!(
        outcome.outcome,
        ScheduleOutcome::Ran,
        "F30 schedule_runs_one_pass_when_due: outcome"
    );
    assert!(
        outcome.pass.is_some(),
        "F30 schedule_runs_one_pass_when_due: pass summary reported"
    );
    support::assert_outcome_text(
        &outcome,
        "maintenance_ran",
        "maintenance ran",
        "維護已執行",
        "schedule_runs_one_pass_when_due",
    );
    assert_eq!(
        support::pass_count(&fx, support::SCHEDULE_PROJECT),
        before + 1,
        "F30 schedule_runs_one_pass_when_due: exactly one new pass record"
    );
}

#[test]
fn schedule_concurrent_callers_run_exactly_one_pass() {
    use wefton_feature_ports::maintenance::ScheduleOutcome;
    let fx = support::setup("schedule_concurrent_callers_run_exactly_one_pass");
    let now = Arc::new(std::sync::Mutex::new(SystemTime::now()));
    let coord = support::schedule_coordinator(&fx, now);
    let before = support::pass_count(&fx, support::SCHEDULE_PROJECT);
    // Caller 1 holds the project's maintenance lock the way a running pass
    // does; caller 2 must see already_running at once (the lock attempt is
    // nonwaiting) and run nothing. Holding the lock directly keeps the
    // overlap deterministic: a second due-check after a completed pass would
    // correctly answer not_due instead.
    let mut options = wefton_state_ports::store::default_lock_options();
    options.timeout = std::time::Duration::ZERO;
    let held = fx
        .state
        .store()
        .acquire_file_lock(&fx.root.join("maintenance.lock"), &options)
        .expect("F30 schedule_concurrent_callers_run_exactly_one_pass: hold the lock");
    let worker = {
        let coord = coord.clone();
        std::thread::spawn(move || coord.schedule_maintenance(support::SCHEDULE_PROJECT))
    };
    let started = std::time::Instant::now();
    let loser = worker
        .join()
        .expect("F30: worker joins")
        .expect("F30 schedule_concurrent_callers_run_exactly_one_pass: worker due-check runs");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(60),
        "F30 schedule_concurrent_callers_run_exactly_one_pass: loser waited for the lock"
    );
    assert_eq!(
        loser.outcome,
        ScheduleOutcome::AlreadyRunning,
        "F30 schedule_concurrent_callers_run_exactly_one_pass: loser sees already_running"
    );
    support::assert_outcome_text(
        &loser,
        "maintenance_already_running",
        "maintenance already running",
        "維護正在執行中",
        "schedule_concurrent_callers_run_exactly_one_pass",
    );
    assert!(
        loser.pass.is_none(),
        "F30 schedule_concurrent_callers_run_exactly_one_pass: loser runs nothing"
    );
    assert_eq!(
        support::pass_count(&fx, support::SCHEDULE_PROJECT),
        before,
        "F30 schedule_concurrent_callers_run_exactly_one_pass: loser records no pass"
    );
    held.release()
        .expect("F30 schedule_concurrent_callers_run_exactly_one_pass: release the lock");
    let winner = coord
        .schedule_maintenance(support::SCHEDULE_PROJECT)
        .expect("F30 schedule_concurrent_callers_run_exactly_one_pass: winner due-check runs");
    assert_eq!(
        winner.outcome,
        ScheduleOutcome::Ran,
        "F30 schedule_concurrent_callers_run_exactly_one_pass: winner runs"
    );
    assert_eq!(
        support::pass_count(&fx, support::SCHEDULE_PROJECT),
        before + 1,
        "F30 schedule_concurrent_callers_run_exactly_one_pass: exactly one new pass record"
    );
}

#[test]
fn schedule_release_gap_runs_exactly_one_pass() {
    use wefton_feature_ports::maintenance::ScheduleOutcome;
    let fx = support::setup("schedule_release_gap_runs_exactly_one_pass");
    let now = Arc::new(std::sync::Mutex::new(SystemTime::now()));
    // The second due caller: a plain coordinator over the same store,
    // audit log and fake clock. It runs inside the first pass's lock
    // release (after the real release), so it crosses exactly the
    // release-to-index gap with no sleeps and no timing dependence: with
    // the timestamp recorded under the lock it already reads the new
    // time and answers not_due; with the write after the release it
    // still reads the old time and starts a second pass.
    let (first_coord, second_outcome) = support::coordinator_with_release_hook(&fx, now);
    let before = support::pass_count(&fx, support::SCHEDULE_PROJECT);
    let first = first_coord
        .schedule_maintenance(support::SCHEDULE_PROJECT)
        .expect("F30 schedule_release_gap_runs_exactly_one_pass: first due-check runs");
    assert_eq!(
        first.outcome,
        ScheduleOutcome::Ran,
        "F30 schedule_release_gap_runs_exactly_one_pass: first caller runs"
    );
    let second = second_outcome
        .lock()
        .unwrap()
        .take()
        .expect("F30 schedule_release_gap_runs_exactly_one_pass: hook ran the second caller");
    assert_eq!(
        second.outcome,
        ScheduleOutcome::NotDue,
        "F30 schedule_release_gap_runs_exactly_one_pass: second caller reads the recorded pass"
    );
    support::assert_outcome_text(
        &second,
        "maintenance_not_due",
        "maintenance not due",
        "維護尚未到期",
        "schedule_release_gap_runs_exactly_one_pass",
    );
    assert_eq!(
        support::pass_count(&fx, support::SCHEDULE_PROJECT),
        before + 1,
        "F30 schedule_release_gap_runs_exactly_one_pass: exactly one new pass record"
    );
}

#[test]
fn schedule_stale_pre_lock_reader_goes_not_due() {
    use wefton_feature_ports::maintenance::ScheduleOutcome;
    let fx = support::setup("schedule_stale_pre_lock_reader_goes_not_due");
    let now = Arc::new(std::sync::Mutex::new(SystemTime::now()));
    // Caller B: a plain coordinator over the same store, audit log and fake
    // clock. It runs a full pass inside caller A's lock acquire (after A's
    // pre-lock read said due, before A holds the lock), so A crosses
    // exactly the stale-read window with no sleeps and no timing
    // dependence: with the under-lock recheck A reads B's new pass time
    // and answers not_due; without it A runs a second pass.
    let stale = support::coordinator_with_acquire_hook(&fx, now.clone());
    let before = support::pass_count(&fx, support::SCHEDULE_PROJECT);
    let outcome = stale
        .schedule_maintenance(support::SCHEDULE_PROJECT)
        .expect("F30 schedule_stale_pre_lock_reader_goes_not_due: A due-check runs");
    assert_eq!(
        outcome.outcome,
        ScheduleOutcome::NotDue,
        "F30 schedule_stale_pre_lock_reader_goes_not_due: stale reader goes not_due"
    );
    // The durable record holds B's pass time. (The reported last-pass time
    // is the max of that and the audit event's real-time stamp, so only the
    // store read is pinned here.)
    assert_eq!(
        support::stored_last_pass(&fx, support::SCHEDULE_PROJECT),
        Some(*now.lock().unwrap()),
        "F30 schedule_stale_pre_lock_reader_goes_not_due: B's pass time recorded"
    );
    support::assert_outcome_text(
        &outcome,
        "maintenance_not_due",
        "maintenance not due",
        "維護尚未到期",
        "schedule_stale_pre_lock_reader_goes_not_due",
    );
    assert_eq!(
        support::pass_count(&fx, support::SCHEDULE_PROJECT),
        before + 1,
        "F30 schedule_stale_pre_lock_reader_goes_not_due: exactly one new pass record"
    );
}

// Retain the public test paths when splitting the schedule cases.
include!("f_f_maintenance_30_refusals/schedule_history.rs");

#[test]
fn f30_claim_skew_returns_tolerance() {
    let fx = support::setup("f30_claim_skew_returns_tolerance");
    let before = support::snapshot(&fx.root);
    let skew = wefton_maintenance::ops_schedule::claim_clock_skew_ms()
        .expect("F30 f30_claim_skew_returns_tolerance: skew returns");
    assert_eq!(
        skew,
        wefton_maintenance::ops_schedule::HOST_RETENTION_CLAIM_SKEW_MS,
        "F30 f30_claim_skew_returns_tolerance: documented tolerance"
    );
    for reason in [
        "host_retention_started",
        "host_retention_already_running",
        "host_retention_initialized",
        "host_retention_not_due",
    ] {
        let (en, zh) = wefton_maintenance::ops_schedule::host_retention_reason_text(reason)
            .unwrap_or_else(|| panic!("F30: no text for {reason}"));
        assert!(
            !en.is_empty() && en.chars().all(|c| (c as u32) < 0x80),
            "F30 f30_claim_skew_returns_tolerance: en line for {reason}"
        );
        assert!(
            zh.chars().any(|c| (c as u32) > 0x7F),
            "F30 f30_claim_skew_returns_tolerance: zh-TW line for {reason}"
        );
    }
    support::assert_unchanged(&before, &fx.root, "f30_claim_skew_returns_tolerance");
}

#[test]
fn host_retention_start_initializes_then_not_due() {
    let fx = support::setup("host_retention_start_initializes_then_not_due");
    support::seed(&fx, "startup-claim.json", b"{\"token\":\"token-f30\"}");
    support::seed(&fx, "host-retention.marker", b"marker-f30");
    support::seed(&fx, "sentinel.txt", b"sentinel-f30");
    let state: Arc<dyn wefton_state_ports::store::StatePorts> = fx.state.clone();
    let process: Arc<dyn wefton_execution_ports::process::ProcessPort> = fx.process.clone();
    let engine = wefton_isolation_backends::linux_bubblewrap::BubblewrapBackend;
    let agents = support::EmptyAgents;
    let lease = wefton::store_lease::open_store_lease_service(&fx.root);
    let probe = wefton::store_lease::native_owner_probe();
    let now = SystemTime::now();
    let request = wefton_maintenance::ops_schedule::RetentionStartRequest {
        data_dir: fx.root.clone(),
        project: support::project_record(),
        host_root: fx.root.join("host"),
        engine: None,
        now,
    };
    let mut warnings: Vec<String> = Vec::new();
    let mut warn = |line: &str| warnings.push(line.to_string());
    let first = wefton_maintenance::ops_schedule::start_host_retention_if_due(
        state.as_ref(),
        process.as_ref(),
        &engine,
        &agents,
        &lease,
        probe.as_ref(),
        &request,
        &mut warn,
    )
    .expect("F30 host_retention_start_initializes_then_not_due: first start runs");
    assert_eq!(
        first,
        wefton_maintenance::ops_schedule::RetentionStart::Initialized,
        "F30 host_retention_start_initializes_then_not_due: no history initializes"
    );
    assert_eq!(
        support::host_pass_count(&fx),
        0,
        "F30 host_retention_start_initializes_then_not_due: baseline writes no pass"
    );
    let before = support::snapshot(&fx.root);
    let mut warn = |line: &str| warnings.push(line.to_string());
    let second = wefton_maintenance::ops_schedule::start_host_retention_if_due(
        state.as_ref(),
        process.as_ref(),
        &engine,
        &agents,
        &lease,
        probe.as_ref(),
        &request,
        &mut warn,
    )
    .expect("F30 host_retention_start_initializes_then_not_due: second start runs");
    assert_eq!(
        second,
        wefton_maintenance::ops_schedule::RetentionStart::NotDue,
        "F30 host_retention_start_initializes_then_not_due: fresh baseline is not due"
    );
    assert!(
        warnings.is_empty(),
        "F30 host_retention_start_initializes_then_not_due: warning emitted"
    );
    support::assert_unchanged(
        &before,
        &fx.root,
        "host_retention_start_initializes_then_not_due",
    );
}

#[test]
fn f30_claim_release_refuses_stale_and_frees_current() {
    use wefton_foundation::core_error::JsonValue;
    let fx = support::setup("f30_claim_release_refuses_stale_and_frees_current");
    support::seed(&fx, "startup.lock", b"token-f30");
    let state: Arc<dyn wefton_state_ports::store::StatePorts> = fx.state.clone();
    let lease = wefton::store_lease::open_store_lease_service(&fx.root);
    let now = SystemTime::now();
    let old = now - std::time::Duration::from_secs(7 * 3_600);
    let old_elapsed = old
        .duration_since(SystemTime::UNIX_EPOCH)
        .expect("F30: old time after epoch");
    let host_root = fx.root.join("host");
    state
        .store()
        .insert(
            wefton_maintenance::ops_schedule::HOST_RETENTION_CLAIM_COLLECTION,
            &wefton_state_ports::store::InsertRecord {
                id: support::host_claim_id_for(&host_root),
                fields: std::collections::BTreeMap::from([
                    (
                        "token".to_string(),
                        JsonValue::String("token-a-f30".to_string()),
                    ),
                    (
                        "pid".to_string(),
                        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                            111_111,
                        )),
                    ),
                    ("process_started_at_ms".to_string(), JsonValue::Null),
                    (
                        "claimed_at_secs".to_string(),
                        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                            old_elapsed.as_secs(),
                        )),
                    ),
                    (
                        "claimed_at_nanos".to_string(),
                        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                            u64::from(old_elapsed.subsec_nanos()),
                        )),
                    ),
                    (
                        "last_pass_secs".to_string(),
                        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                            old_elapsed.as_secs(),
                        )),
                    ),
                    (
                        "last_pass_nanos".to_string(),
                        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                            u64::from(old_elapsed.subsec_nanos()),
                        )),
                    ),
                ]),
            },
        )
        .expect("F30: seed owned claim");
    let before = support::snapshot(&fx.root);
    let stale = wefton_maintenance::ops_schedule::release_host_retention_claim(
        state.as_ref(),
        &lease,
        &host_root,
        "foreign-token-f30",
    )
    .expect_err("F30 f30_claim_release_refuses_stale_and_frees_current: stale refuses");
    assert_eq!(
        stale.details.get("reason"),
        Some(&JsonValue::String(
            "host_retention_release_refused".to_string()
        )),
        "F30: stale release reason"
    );
    wefton_maintenance::ops_schedule::release_host_retention_claim(
        state.as_ref(),
        &lease,
        &host_root,
        "token-a-f30",
    )
    .expect("F30: right token frees");
    let late = wefton_maintenance::ops_schedule::release_host_retention_claim(
        state.as_ref(),
        &lease,
        &host_root,
        "token-a-f30",
    )
    .expect_err("F30: late release refuses");
    assert_eq!(
        late.details.get("reason"),
        Some(&JsonValue::String(
            "host_retention_release_refused".to_string()
        )),
        "F30: late release reason"
    );
    let _ = before;
}

const WORKER_PROJECT: &str = "project_0123456789abcdef0123456789abcdf0";

fn worker_project(now: SystemTime) -> wefton_feature_ports::projects::ProjectRecord {
    wefton_feature_ports::projects::ProjectRecord {
        id: WORKER_PROJECT.into(),
        name: "f30".into(),
        repo: None,
        policy: wefton_foundation::core_error::JsonValue::Null,
        created_at: now,
    }
}

fn seed_worker_project(fx: &support::Fixture) {
    fx.state
        .store()
        .insert(
            "projects",
            &wefton_state_ports::store::InsertRecord {
                id: WORKER_PROJECT.into(),
                fields: std::collections::BTreeMap::from([
                    (
                        "name".into(),
                        wefton_foundation::core_error::JsonValue::String("f30".into()),
                    ),
                    (
                        "createdAt".into(),
                        wefton_foundation::core_error::JsonValue::String(
                            "2026-01-01T00:00:00.000Z".into(),
                        ),
                    ),
                ]),
            },
        )
        .expect("F30: seed worker project");
}

#[test]
fn host_retention_worker_runs_in_process() {
    let fx = support::setup("host_retention_worker_runs_in_process");
    let state: Arc<dyn wefton_state_ports::store::StatePorts> = fx.state.clone();
    let process: Arc<dyn wefton_execution_ports::process::ProcessPort> = fx.process.clone();
    let engine = wefton_isolation_backends::linux_bubblewrap::BubblewrapBackend;
    let agents = support::EmptyAgents;
    let lease = wefton::store_lease::open_store_lease_service(&fx.root);
    let probe = wefton::store_lease::native_owner_probe();
    let now = SystemTime::now();
    let old = now - std::time::Duration::from_secs(7 * 3_600);
    let old_elapsed = old
        .duration_since(SystemTime::UNIX_EPOCH)
        .expect("F30: old time after epoch");
    let host_root = fx.root.join("host");
    state
        .store()
        .insert(
            wefton_maintenance::ops_schedule::HOST_RETENTION_CLAIM_COLLECTION,
            &wefton_state_ports::store::InsertRecord {
                id: support::host_claim_id_for(&host_root),
                fields: std::collections::BTreeMap::from([
                    (
                        "token".to_string(),
                        wefton_foundation::core_error::JsonValue::String(String::new()),
                    ),
                    (
                        "pid".to_string(),
                        wefton_foundation::core_error::JsonValue::Number(
                            wefton_foundation::core_error::JsonNumber::Unsigned(0),
                        ),
                    ),
                    (
                        "process_started_at_ms".to_string(),
                        wefton_foundation::core_error::JsonValue::Null,
                    ),
                    (
                        "claimed_at_secs".to_string(),
                        wefton_foundation::core_error::JsonValue::Null,
                    ),
                    (
                        "claimed_at_nanos".to_string(),
                        wefton_foundation::core_error::JsonValue::Null,
                    ),
                    (
                        "last_pass_secs".to_string(),
                        wefton_foundation::core_error::JsonValue::Number(
                            wefton_foundation::core_error::JsonNumber::Unsigned(
                                old_elapsed.as_secs(),
                            ),
                        ),
                    ),
                    (
                        "last_pass_nanos".to_string(),
                        wefton_foundation::core_error::JsonValue::Number(
                            wefton_foundation::core_error::JsonNumber::Unsigned(u64::from(
                                old_elapsed.subsec_nanos(),
                            )),
                        ),
                    ),
                ]),
            },
        )
        .expect("F30: seed due baseline");
    seed_worker_project(&fx);
    let request = wefton_maintenance::ops_schedule::RetentionStartRequest {
        data_dir: fx.root.clone(),
        project: worker_project(now),
        host_root,
        engine: None,
        now,
    };
    let mut warn = |_: &str| panic!("unexpected warn call");
    let outcome = wefton_maintenance::ops_schedule::start_host_retention_if_due(
        state.as_ref(),
        process.as_ref(),
        &engine,
        &agents,
        &lease,
        probe.as_ref(),
        &request,
        &mut warn,
    )
    .expect("F30 host_retention_worker_runs_in_process: due start runs");
    assert_eq!(
        outcome,
        wefton_maintenance::ops_schedule::RetentionStart::Started,
        "F30 host_retention_worker_runs_in_process: due starts in-process worker"
    );
    assert_eq!(
        support::host_pass_count(&fx),
        1,
        "F30 host_retention_worker_runs_in_process: one pass recorded"
    );
}

#[test]
fn f30_worker_run_records_pass_and_idempotent() {
    let fx = support::setup("f30_worker_run_records_pass_and_idempotent");
    support::seed(&fx, "startup-claim.json", b"{\"token\":\"token-f30\"}");
    support::seed(&fx, "host-retention.marker", b"marker-f30");
    let state: Arc<dyn wefton_state_ports::store::StatePorts> = fx.state.clone();
    let process: Arc<dyn wefton_execution_ports::process::ProcessPort> = fx.process.clone();
    let engine = wefton_isolation_backends::linux_bubblewrap::BubblewrapBackend;
    let agents = support::EmptyAgents;
    let lease = wefton::store_lease::open_store_lease_service(&fx.root);
    let probe = wefton::store_lease::native_owner_probe();
    let now = SystemTime::now();
    let old = now - std::time::Duration::from_secs(7 * 3_600);
    let old_elapsed = old
        .duration_since(SystemTime::UNIX_EPOCH)
        .expect("F30: old time after epoch");
    let host_root = fx.root.join("host");
    state
        .store()
        .insert(
            wefton_maintenance::ops_schedule::HOST_RETENTION_CLAIM_COLLECTION,
            &wefton_state_ports::store::InsertRecord {
                id: support::host_claim_id_for(&host_root),
                fields: std::collections::BTreeMap::from([
                    (
                        "token".to_string(),
                        wefton_foundation::core_error::JsonValue::String(String::new()),
                    ),
                    (
                        "pid".to_string(),
                        wefton_foundation::core_error::JsonValue::Number(
                            wefton_foundation::core_error::JsonNumber::Unsigned(0),
                        ),
                    ),
                    (
                        "process_started_at_ms".to_string(),
                        wefton_foundation::core_error::JsonValue::Null,
                    ),
                    (
                        "claimed_at_secs".to_string(),
                        wefton_foundation::core_error::JsonValue::Null,
                    ),
                    (
                        "claimed_at_nanos".to_string(),
                        wefton_foundation::core_error::JsonValue::Null,
                    ),
                    (
                        "last_pass_secs".to_string(),
                        wefton_foundation::core_error::JsonValue::Number(
                            wefton_foundation::core_error::JsonNumber::Unsigned(
                                old_elapsed.as_secs(),
                            ),
                        ),
                    ),
                    (
                        "last_pass_nanos".to_string(),
                        wefton_foundation::core_error::JsonValue::Number(
                            wefton_foundation::core_error::JsonNumber::Unsigned(u64::from(
                                old_elapsed.subsec_nanos(),
                            )),
                        ),
                    ),
                ]),
            },
        )
        .expect("F30: seed due baseline");
    seed_worker_project(&fx);
    let request = wefton_maintenance::ops_schedule::RetentionStartRequest {
        data_dir: fx.root.clone(),
        project: worker_project(now),
        host_root,
        engine: None,
        now,
    };
    let mut warn = |_: &str| panic!("unexpected warn call");
    let outcome = wefton_maintenance::ops_schedule::start_host_retention_if_due(
        state.as_ref(),
        process.as_ref(),
        &engine,
        &agents,
        &lease,
        probe.as_ref(),
        &request,
        &mut warn,
    )
    .expect("F30 f30_worker_run_records_pass_and_idempotent: due start runs");
    assert_eq!(
        outcome,
        wefton_maintenance::ops_schedule::RetentionStart::Started,
        "F30: due starts worker"
    );
    assert_eq!(support::host_pass_count(&fx), 1, "F30: one pass recorded");
    let mut warn = |_: &str| panic!("unexpected warn call");
    let rerun = wefton_maintenance::ops_schedule::start_host_retention_if_due(
        state.as_ref(),
        process.as_ref(),
        &engine,
        &agents,
        &lease,
        probe.as_ref(),
        &request,
        &mut warn,
    )
    .expect("F30: rerun runs");
    assert_eq!(
        rerun,
        wefton_maintenance::ops_schedule::RetentionStart::NotDue,
        "F30: rerun after finish is not due"
    );
    assert_eq!(
        support::host_pass_count(&fx),
        1,
        "F30: rerun records no second pass"
    );
}

#[test]
fn f30_host_due_refuses() {
    let fx = support::setup("f30_host_due_refuses");
    support::seed(&fx, "host-retention.marker", b"marker-f30");
    support::seed(&fx, "sentinel.txt", b"sentinel-f30");
    let before = support::snapshot(&fx.root);
    let state: Arc<dyn wefton_state_ports::store::StatePorts> = fx.state.clone();
    let process: Arc<dyn wefton_execution_ports::process::ProcessPort> = fx.process.clone();
    let engine: &dyn wefton_execution_ports::isolation_backend::IsolationBackend =
        &wefton_isolation_backends::linux_bubblewrap::BubblewrapBackend;
    let agents: Arc<dyn AgentService> = Arc::new(fx.handles.clone());
    let request = wefton_maintenance::ops_retention_host::HostRetentionRequest {
        data_dir: fx.root.clone(),
        project: support::project_record(),
        actor: "human:operator".to_string(),
        dry_run: false,
        include: vec![PruneTarget::Data],
        host_root: None,
        lock_held: false,
        now: SystemTime::now(),
    };
    let result = wefton_maintenance::ops_retention_host::run_host_retention_if_due(
        state.as_ref(),
        process.as_ref(),
        engine,
        agents.as_ref(),
        &request,
    );
    let error = result.expect_err("F30 f30_host_due_refuses: expected refusal");
    support::assert_refusal(
        &error,
        "host_retention_due_check_not_in_first_release",
        "f30_host_due_refuses",
    );
    support::assert_unchanged(&before, &fx.root, "f30_host_due_refuses");
}

#[test]
fn f30_snapshot_records_metadata_and_directories() {
    use std::os::unix::fs::PermissionsExt;
    let fx = support::setup("f30_snapshot_records_metadata_and_directories");
    support::seed(&fx, "startup-claim.json", b"{\"token\":\"token-f30\"}");
    let before = support::snapshot(&fx.root);
    std::fs::set_permissions(
        fx.root.join("startup-claim.json"),
        std::fs::Permissions::from_mode(0o600),
    )
    .expect("change seeded file permissions");
    std::fs::create_dir(fx.root.join("empty-dir")).expect("create empty directory");
    let after = support::snapshot(&fx.root);
    assert_ne!(
        before, after,
        "F30 f30_snapshot_records_metadata_and_directories: snapshot blind to metadata/directory changes"
    );
}

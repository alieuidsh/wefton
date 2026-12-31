//! ACCEPTANCE:
mod f_f_maintenance_77_support;

use f_f_maintenance_77_support::{
    EmptyAgents, FailAgents, FailBackend, FailProcess, FailState, MemLease, MemState, TempDir,
    TestProbe, agent_calls, backend_calls, make_project, process_calls,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue};

fn assert_refusal(error: &wefton_foundation::core_error::WeftonError, reason: &str) {
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "not supported in this release");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(reason.to_string()))
    );
    assert_eq!(
        error.details.get("message_zh_tw"),
        Some(&JsonValue::String("本版本不支援".to_string()))
    );
}

fn assert_reason_text(reason: &str, test: &str) {
    let (en, zh) = wefton_maintenance::ops_schedule::host_retention_reason_text(reason)
        .unwrap_or_else(|| panic!("F77 {test}: no text for {reason}"));
    assert!(
        !en.is_empty() && en.chars().all(|c| (c as u32) < 0x80),
        "F77 {test}: en line for {reason} carries non-ASCII"
    );
    assert!(
        zh.chars().any(|c| (c as u32) > 0x7F),
        "F77 {test}: zh-TW line for {reason} has no CJK text"
    );
    assert!(
        !zh.contains(en),
        "F77 {test}: zh-TW line for {reason} interpolates English"
    );
}

fn fixed_start() -> std::time::SystemTime {
    std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000)
}

fn claim_id_for(host_root: &std::path::Path) -> String {
    use sha2::Digest as _;
    let mut hasher = sha2::Sha256::new();
    hasher.update(host_root.to_string_lossy().as_bytes());
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn seed_claim(
    state: &MemState,
    host_root: &std::path::Path,
    token: &str,
    pid: u32,
    started: Option<std::time::SystemTime>,
    claimed: Option<std::time::SystemTime>,
    last_pass: std::time::SystemTime,
) {
    use wefton_state_ports::store::StatePorts;
    let mut fields = std::collections::BTreeMap::from([
        ("token".to_string(), JsonValue::String(token.to_string())),
        (
            "pid".to_string(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                u64::from(pid),
            )),
        ),
    ]);
    match started.and_then(|at| {
        at.duration_since(std::time::SystemTime::UNIX_EPOCH)
            .ok()
            .map(|elapsed| elapsed.as_millis().min(u128::from(u64::MAX)) as u64)
    }) {
        Some(millis) => {
            fields.insert(
                "process_started_at_ms".to_string(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(millis)),
            );
        }
        None => {
            fields.insert("process_started_at_ms".to_string(), JsonValue::Null);
        }
    }
    if let Some(at) = claimed.and_then(|at| {
        at.duration_since(std::time::SystemTime::UNIX_EPOCH)
            .ok()
            .map(|elapsed| (elapsed.as_secs(), u64::from(elapsed.subsec_nanos())))
    }) {
        fields.insert(
            "claimed_at_secs".to_string(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(at.0)),
        );
        fields.insert(
            "claimed_at_nanos".to_string(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(at.1)),
        );
    }
    let elapsed = last_pass
        .duration_since(std::time::SystemTime::UNIX_EPOCH)
        .unwrap_or_default();
    fields.insert(
        "last_pass_secs".to_string(),
        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
            elapsed.as_secs(),
        )),
    );
    fields.insert(
        "last_pass_nanos".to_string(),
        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
            u64::from(elapsed.subsec_nanos()),
        )),
    );
    state
        .store()
        .insert(
            wefton_maintenance::ops_schedule::HOST_RETENTION_CLAIM_COLLECTION,
            &wefton_state_ports::store::InsertRecord {
                id: claim_id_for(host_root),
                fields,
            },
        )
        .expect("seed host claim");
}

fn claim_version(state: &MemState, host_root: &std::path::Path) -> Option<u64> {
    use wefton_state_ports::store::StatePorts;
    state
        .store()
        .get(
            wefton_maintenance::ops_schedule::HOST_RETENTION_CLAIM_COLLECTION,
            &claim_id_for(host_root),
        )
        .expect("read host claim")
        .map(|record| record.version)
}

#[test]
fn claim_clock_skew_returns_tolerance() {
    let temp = TempDir::new("clock-skew");
    let seeded = temp.seed();
    let skew = wefton_maintenance::ops_schedule::claim_clock_skew_ms()
        .expect("F77 claim_clock_skew_returns_tolerance: skew returns");
    assert_eq!(
        skew,
        wefton_maintenance::ops_schedule::HOST_RETENTION_CLAIM_SKEW_MS,
        "F77 claim_clock_skew_returns_tolerance: documented tolerance"
    );
    assert_eq!(skew, 2_000, "F77 claim_clock_skew_returns_tolerance: 2s");
    for reason in [
        "host_retention_started",
        "host_retention_already_running",
        "host_retention_initialized",
        "host_retention_not_due",
        "host_retention_worker_spawn_failed",
        "host_retention_worker_failed",
        "host_retention_claim_unreadable",
        "host_retention_claim_corrupt",
        "host_retention_release_refused",
        "host_retention_lease_unavailable",
        "host_retention_token_unavailable",
        "host_retention_claim_superseded",
        "host_retention_invalid_host_root",
        "host_retention_projects_capped",
        "host_retention_policy_invalid",
        "maintenance_running",
        "filesystem_boundary_unavailable",
        "project_store_unavailable",
    ] {
        assert_reason_text(reason, "claim_clock_skew_returns_tolerance");
    }
    temp.assert_unchanged(&seeded);
}

fn start_request(
    temp: &TempDir,
    now: std::time::SystemTime,
) -> wefton_maintenance::ops_schedule::RetentionStartRequest {
    wefton_maintenance::ops_schedule::RetentionStartRequest {
        data_dir: temp.path.clone(),
        project: make_project(&temp.path),
        host_root: temp.path.clone(),
        engine: None,
        now,
    }
}

#[test]
fn host_retention_start_initializes_then_not_due() {
    let temp = TempDir::new("start-init");
    let seeded = temp.seed();
    let state = MemState::new(&temp.path);
    let process = FailProcess::default();
    let engine = FailBackend::default();
    let agents = EmptyAgents::default();
    let lease = MemLease::new();
    let probe = TestProbe::new(424_242, Some(fixed_start()));
    let now = fixed_start();
    let request = start_request(&temp, now);
    let mut warnings = Vec::new();
    let mut warn = |line: &str| warnings.push(line.to_string());
    let first = wefton_maintenance::ops_schedule::start_host_retention_if_due(
        &state, &process, &engine, &agents, &lease, &probe, &request, &mut warn,
    )
    .expect("F77 host_retention_start_initializes_then_not_due: first start runs");
    assert_eq!(
        first,
        wefton_maintenance::ops_schedule::RetentionStart::Initialized,
        "F77 host_retention_start_initializes_then_not_due: no history initializes"
    );
    assert_eq!(
        state.host_pass_count(),
        0,
        "F77 host_retention_start_initializes_then_not_due: baseline writes no pass"
    );
    let version = claim_version(&state, &temp.path).expect("F77: baseline record exists");
    let mut warn = |line: &str| warnings.push(line.to_string());
    let second = wefton_maintenance::ops_schedule::start_host_retention_if_due(
        &state, &process, &engine, &agents, &lease, &probe, &request, &mut warn,
    )
    .expect("F77 host_retention_start_initializes_then_not_due: second start runs");
    assert_eq!(
        second,
        wefton_maintenance::ops_schedule::RetentionStart::NotDue,
        "F77 host_retention_start_initializes_then_not_due: fresh baseline is not due"
    );
    assert_eq!(
        claim_version(&state, &temp.path),
        Some(version),
        "F77 host_retention_start_initializes_then_not_due: not due writes nothing"
    );
    assert_eq!(
        state.host_pass_count(),
        0,
        "F77 host_retention_start_initializes_then_not_due: no pass recorded"
    );
    assert!(warnings.is_empty(), "F77: unexpected warn call");
    temp.assert_unchanged(&seeded);
}

#[test]
fn host_retention_start_runs_one_worker_when_due() {
    let temp = TempDir::new("start-due");
    let seeded = temp.seed();
    let state = MemState::new(&temp.path);
    let process = FailProcess::default();
    let engine = FailBackend::default();
    let agents = EmptyAgents::default();
    let lease = MemLease::new();
    let now = fixed_start();
    let probe = TestProbe::new(424_243, Some(now));
    let old = now - std::time::Duration::from_secs(7 * 3_600);
    seed_claim(&state, &temp.path, "", 0, None, None, old);
    let request = start_request(&temp, now);
    let mut warn = |_: &str| panic!("unexpected warn call");
    let outcome = wefton_maintenance::ops_schedule::start_host_retention_if_due(
        &state, &process, &engine, &agents, &lease, &probe, &request, &mut warn,
    )
    .expect("F77 host_retention_start_runs_one_worker_when_due: due start runs");
    assert_eq!(
        outcome,
        wefton_maintenance::ops_schedule::RetentionStart::Started,
        "F77 host_retention_start_runs_one_worker_when_due: due starts one worker"
    );
    assert_eq!(
        state.host_pass_count(),
        1,
        "F77 host_retention_start_runs_one_worker_when_due: one pass recorded"
    );
    assert_eq!(process_calls(&process), 0, "process port invoked");
    assert_eq!(backend_calls(&engine), 0, "engine port invoked");
    temp.assert_unchanged(&seeded);
}

#[test]
fn host_retention_start_refuses_second_worker_while_live() {
    let temp = TempDir::new("start-live");
    let seeded = temp.seed();
    let state = MemState::new(&temp.path);
    let process = FailProcess::default();
    let engine = FailBackend::default();
    let agents = EmptyAgents::default();
    let lease = MemLease::new();
    let now = fixed_start();
    let probe = TestProbe::new(424_244, Some(now));
    let old = now - std::time::Duration::from_secs(7 * 3_600);
    seed_claim(
        &state,
        &temp.path,
        "live-token-77",
        424_244,
        Some(now),
        Some(now),
        old,
    );
    let request = start_request(&temp, now);
    let mut warn = |_: &str| panic!("unexpected warn call");
    let outcome = wefton_maintenance::ops_schedule::start_host_retention_if_due(
        &state, &process, &engine, &agents, &lease, &probe, &request, &mut warn,
    )
    .expect("F77 host_retention_start_refuses_second_worker_while_live: start runs");
    assert_eq!(
        outcome,
        wefton_maintenance::ops_schedule::RetentionStart::AlreadyRunning,
        "F77 host_retention_start_refuses_second_worker_while_live: live owner refuses"
    );
    assert_eq!(
        state.host_pass_count(),
        0,
        "F77 host_retention_start_refuses_second_worker_while_live: no second pass"
    );
    temp.assert_unchanged(&seeded);
}

#[test]
fn host_retention_release_refuses_stale_and_frees_current() {
    let temp = TempDir::new("release");
    let seeded = temp.seed();
    let state = MemState::new(&temp.path);
    let lease = MemLease::new();
    let now = fixed_start();
    let old = now - std::time::Duration::from_secs(7 * 3_600);
    seed_claim(
        &state,
        &temp.path,
        "token-a-77",
        111_111,
        Some(old),
        Some(old),
        old,
    );
    let stale = wefton_maintenance::ops_schedule::release_host_retention_claim(
        &state,
        &lease,
        &temp.path,
        "foreign-token-77",
    )
    .expect_err("F77 host_retention_release_refuses_stale_and_frees_current: foreign refused");
    assert_eq!(
        stale.details.get("reason"),
        Some(&JsonValue::String(
            "host_retention_release_refused".to_string()
        )),
        "F77: stale release reason"
    );
    assert_reason_text(
        "host_retention_release_refused",
        "host_retention_release_refuses_stale_and_frees_current",
    );
    wefton_maintenance::ops_schedule::release_host_retention_claim(
        &state,
        &lease,
        &temp.path,
        "token-a-77",
    )
    .expect("F77: right token frees");
    let again = wefton_maintenance::ops_schedule::release_host_retention_claim(
        &state,
        &lease,
        &temp.path,
        "token-a-77",
    )
    .expect_err("F77: second release of freed claim refuses");
    assert_eq!(
        again.details.get("reason"),
        Some(&JsonValue::String(
            "host_retention_release_refused".to_string()
        )),
        "F77: late release refuses"
    );
    temp.assert_unchanged(&seeded);
}

#[test]
fn host_retention_worker_is_idempotent_and_in_process() {
    let temp = TempDir::new("worker-run");
    let seeded = temp.seed();
    let state = MemState::new(&temp.path);
    let process = FailProcess::default();
    let engine = FailBackend::default();
    let agents = EmptyAgents::default();
    let lease = MemLease::new();
    let now = fixed_start();
    let probe = TestProbe::new(424_245, Some(now));
    let old = now - std::time::Duration::from_secs(7 * 3_600);
    seed_claim(&state, &temp.path, "", 0, None, None, old);
    let request = start_request(&temp, now);
    let mut warn = |_: &str| panic!("unexpected warn call");
    let outcome = wefton_maintenance::ops_schedule::start_host_retention_if_due(
        &state, &process, &engine, &agents, &lease, &probe, &request, &mut warn,
    )
    .expect("F77 host_retention_worker_is_idempotent_and_in_process: start runs");
    assert_eq!(
        outcome,
        wefton_maintenance::ops_schedule::RetentionStart::Started,
        "F77: due starts worker in-process"
    );
    assert_eq!(state.host_pass_count(), 1, "F77: one pass recorded");
    assert_eq!(process_calls(&process), 0, "process port invoked");
    assert_eq!(backend_calls(&engine), 0, "engine port invoked");
    let mut warn = |_: &str| panic!("unexpected warn call");
    let rerun = wefton_maintenance::ops_schedule::start_host_retention_if_due(
        &state, &process, &engine, &agents, &lease, &probe, &request, &mut warn,
    )
    .expect("F77: rerun runs");
    assert_eq!(
        rerun,
        wefton_maintenance::ops_schedule::RetentionStart::NotDue,
        "F77: rerun after finish is not due"
    );
    assert_eq!(
        state.host_pass_count(),
        1,
        "F77: rerun records no second pass"
    );
    let _ = claim_id_for(&temp.path);
    temp.assert_unchanged(&seeded);
}

#[test]
fn host_retention_due_check_not_in_first_release() {
    let temp = TempDir::new("due-check");
    let seeded = temp.seed();
    let state = FailState::default();
    let process = FailProcess::default();
    let engine = FailBackend::default();
    let agents = FailAgents::default();
    let project = make_project(&temp.path);
    let request = wefton_maintenance::ops_retention_host::HostRetentionRequest {
        data_dir: temp.path.clone(),
        project,
        actor: "actor-77".to_string(),
        dry_run: false,
        include: vec![wefton_maintenance::ops_retention_host::PruneTarget::Worktrees],
        host_root: Some(temp.path.clone()),
        lock_held: false,
        now: std::time::SystemTime::UNIX_EPOCH,
    };
    let error = wefton_maintenance::ops_retention_host::run_host_retention_if_due(
        &state, &process, &engine, &agents, &request,
    )
    .unwrap_err();
    assert_refusal(&error, "host_retention_due_check_not_in_first_release");
    assert_eq!(
        state.calls.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "state port invoked"
    );
    assert_eq!(process_calls(&process), 0, "process port invoked");
    assert_eq!(backend_calls(&engine), 0, "engine port invoked");
    assert_eq!(agent_calls(&agents), 0, "agents port invoked");
    temp.assert_unchanged(&seeded);
}
mod claims;

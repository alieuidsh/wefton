#[allow(dead_code, unused_imports)]
#[path = "../../../usage/tests/it/common/budget_fakes.rs"]
mod binding_fixture;
#[allow(dead_code, unused_imports)]
#[path = "../../../lifecycle/tests/it/u_c4_n01_og_lifecycle_support/mod.rs"]
mod ports;
#[path = "../../../feature-ports/tests/it/support/admission_token.rs"]
mod token_fixture;

use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{Duration, UNIX_EPOCH},
};
use wefton_execution_ports::clock::ClockPort;
use wefton_feature_ports::compose::{self, BoundService, ServiceSlot};
use wefton_feature_ports::usage::{PreTurnAdmission, TurnReservationRequest, UsageService};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue as V, WeftonError};
use wefton_process::clock::NativeClock;
use wefton_state_ports::store::{InsertRecord, StatePorts};
const PROJECT: &str = "project_0123456789abcdef0123456789abcdef";

struct Fixture {
    _dir: tempfile::TempDir,
    root: std::path::PathBuf,
    state: Arc<wefton_storage::st_store::StorageStatePorts>,
    _graph: compose::ServiceGraph,
    handles: Arc<compose::ServiceHandles>,
    calls: Arc<std::sync::atomic::AtomicUsize>,
}
fn fixture(
    binding: Option<wefton_contracts::usage_records::UsageBinding>,
    fail_launcher: bool,
) -> Fixture {
    fixture_with_clock(binding, fail_launcher, Arc::new(NativeClock))
}

#[rustfmt::skip]
fn fixture_with_clock(
    binding: Option<wefton_contracts::usage_records::UsageBinding>,
    fail_launcher: bool,
    clock: Arc<dyn ClockPort>,
) -> Fixture {
    fixture_with_state(binding, fail_launcher, clock, |state, _| state)
}

#[rustfmt::skip]
fn fixture_with_state(
    binding: Option<wefton_contracts::usage_records::UsageBinding>,
    fail_launcher: bool,
    clock: Arc<dyn ClockPort>,
    wrap: impl FnOnce(Arc<wefton_storage::st_store::StorageStatePorts>, &std::path::Path) -> Arc<dyn StatePorts>,
) -> Fixture {
    use wefton_storage::{st_audit_log::{open_audit_log, AuditLogOptions}, st_store::{open_file_store, storage_state_ports, FileStoreOptions}};
    let dir = tempfile::tempdir().unwrap(); let root = dir.path();
    std::fs::create_dir(root.join("locks")).unwrap(); std::fs::create_dir_all(root.join("budget").join(PROJECT)).unwrap();
    let store = open_file_store(FileStoreOptions { dir: root.into(), lock_timeout: Duration::from_secs(2), max_cache_bytes: 0 });
    let audit = open_audit_log(AuditLogOptions { file: root.join("audit.log"), lock_timeout: Duration::from_secs(2), max_segment_bytes: 5_000_000 });
    let fs = Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(root).unwrap());
    let credentials = wefton_host_state::signin_store::host_credential_store(root, vec![]).unwrap();
    let state = Arc::new(storage_state_ports(store, audit, Box::new(fs.as_ref().clone()), Box::new(credentials)));
    state.store().insert("projects", &InsertRecord { id: PROJECT.into(), fields: BTreeMap::new() }).unwrap();
    let unused = Arc::new(ports::RecordingExecution::default());
    let inputs = wefton_state_ports::compose::StateInputs { state: wrap(state.clone(), root), filesystem: fs, folder_guard: unused.clone(), token_issuer: unused.clone(), token_verifier: unused.clone(), held: Arc::new(wefton_foundation::redact::held_value_registry()), data_dir: root.into() };
    let execution = wefton_execution_ports::compose::ExecutionInputs { process: Arc::new(wefton_process::tree_supervision::native_tree_supervisor(false)), probe: unused.clone(), backend: Arc::new(wefton_isolation_backends::linux_bubblewrap::BubblewrapBackend), verification_probe: None, retained_backend: None, registration: unused.clone(), http: unused.clone(), clock, platform_scope: wefton_contracts::platform_records::PlatformScope { os: "linux".into(), user_identity: "user".into(), data_dir_identity: root.to_string_lossy().into_owned(), project_id: None }, transports: vec![], status_exclusion: Arc::new(wefton_process::worktree_git::StatusExclusionAdapter), child_environment: BTreeMap::new(), git_run: Arc::new(wefton_process::worktree_git::GitRunAdapter), runner_host: unused.clone(), os_events: unused.clone(), runtime_probe_inputs: unused };
    let mut graph = compose::service_graph(2).unwrap(); let handles = Arc::new(compose::service_handles(&graph)); let owner = ports::graph_fixtures::owner();
    for (slot, service) in ports::graph_fixtures::bindings(&owner) {
        if matches!(slot, ServiceSlot::Projects | ServiceSlot::Usage | ServiceSlot::BatchCheck) || (slot == ServiceSlot::Agents && binding.is_some()) || (slot == ServiceSlot::Isolation && fail_launcher) { continue; }
        compose::bind_service(&handles, service).unwrap();
    }
    if let Some(binding) = binding { compose::bind_service(&handles, BoundService::Agents(Arc::new(binding_fixture::agents(vec![binding], None)))).unwrap(); }
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    if fail_launcher { compose::bind_service(&handles, BoundService::Isolation(Arc::new(UnavailableLauncher(calls.clone())))).unwrap(); }
    wefton_projects::project_store::construct(&inputs, &execution, &handles).unwrap();
    wefton_usage::pacing_compose::construct(&inputs, &execution, &handles).unwrap();
    compose::open_service_graph(&mut graph, &ports::graph_fixtures::deadline()).unwrap();
    Fixture { root: root.to_path_buf(), _dir: dir, state, _graph: graph, handles, calls }
}
fn set_policy(state: &dyn StatePorts, limits: V) {
    state
        .store()
        .update("projects", PROJECT, None, &mut |row| {
            row.fields.insert(
                "policy".into(),
                V::Object(BTreeMap::from([("limits".into(), limits.clone())])),
            );
            Ok(None)
        })
        .unwrap();
}
fn budget(max: V) -> V {
    V::Object(BTreeMap::from([(
        "budget".into(),
        V::Object(BTreeMap::from([(
            "default".into(),
            V::Object(BTreeMap::from([("max_turns".into(), max)])),
        )])),
    )]))
}
fn reason(error: &WeftonError) -> Option<&V> {
    error.details.get("reason")
}
fn request(runtime: &str) -> TurnReservationRequest {
    TurnReservationRequest {
        project_id: PROJECT.into(),
        runtime_plugin_id: runtime.into(),
        agent_id: "a1".into(),
        message_id: "m1".into(),
        attempt: 1,
        now: UNIX_EPOCH + Duration::from_secs(1_794_873_600),
    }
}

#[test]
#[rustfmt::skip]
fn production_admission_uses_real_project_store() {
    let f = fixture(None, false); let state = f.state.as_ref(); let store = state.project_store(PROJECT).unwrap();
    let lock = wefton_state_ports::store::project_lock::ProjectLock::acquire(state.store(), PROJECT).unwrap();
    let req = request("runtime.r"); let token = token_fixture::token(PROJECT, "agent:a");
    for bad in [token_fixture::token("other", "agent:a"), token_fixture::token(PROJECT, "agent:other")] { assert_eq!(reason(&f.handles.admit_turn(&req, "agent:a", &wefton_contracts::model_ids::SeatPool::new(&req.runtime_plugin_id, None, None, None), true, &bad, &lock).unwrap_err()), Some(&V::String("turn_admission_token_mismatch".into()))); }
    assert!(store.list("budget-attempt-map", &|_| true).unwrap().is_empty());
    let first = f.handles.admit_turn(&req, "agent:a", &wefton_contracts::model_ids::SeatPool::new(&req.runtime_plugin_id, None, None, None), true, &token, &lock).unwrap();
    assert!(matches!(&first, PreTurnAdmission::Budget(value) if value.ok));
    assert_eq!(f.handles.admit_turn(&req, "agent:a", &wefton_contracts::model_ids::SeatPool::new(&req.runtime_plugin_id, None, None, None), true, &token, &lock).unwrap(), first);
    let mut next = req.clone(); next.attempt = 2; set_policy(state, budget(V::String("bad".into())));
    assert_eq!(reason(&f.handles.admit_turn(&next, "agent:a", &wefton_contracts::model_ids::SeatPool::new(&next.runtime_plugin_id, None, None, None), true, &token, &lock).unwrap_err()), Some(&V::String("budget_invalid".into())));
    set_policy(state, budget(V::Number(JsonNumber::Unsigned(3))));
    assert!(matches!(f.handles.admit_turn(&next, "agent:a", &wefton_contracts::model_ids::SeatPool::new(&next.runtime_plugin_id, None, None, None), true, &token, &lock).unwrap(), PreTurnAdmission::Budget(value) if value.ok));
    next.attempt = 3; let row = store.list("budget-attempt-map", &|r| r.fields.get("attempt") == Some(&V::Number(JsonNumber::Unsigned(1)))).unwrap().remove(0);
    let update = |state_name: &str, reconciled| { store.update("budget-attempt-map", &row.id, None, &mut |entry| { entry.fields.insert("epoch".into(), V::Number(JsonNumber::Unsigned(0))); entry.fields.insert("state".into(), V::String(state_name.into())); entry.fields.insert("reconciled".into(), V::Bool(reconciled)); if let Some(V::Object(work)) = entry.fields.get_mut("work_identity") { work.insert("owner_epoch".into(), V::Number(JsonNumber::Unsigned(0))); } Ok(None) }).unwrap(); };
    update("unknown", true); assert_eq!(reason(&f.handles.admit_turn(&next, "agent:a", &wefton_contracts::model_ids::SeatPool::new(&next.runtime_plugin_id, None, None, None), true, &token, &lock).unwrap_err()), Some(&V::String("recovery_incomplete".into())));
    update("settled", false); assert_eq!(reason(&f.handles.admit_turn(&next, "agent:a", &wefton_contracts::model_ids::SeatPool::new(&next.runtime_plugin_id, None, None, None), true, &token, &lock).unwrap_err()), Some(&V::String("recovery_incomplete".into())));
    update("settled", true); assert!(matches!(f.handles.admit_turn(&next, "agent:a", &wefton_contracts::model_ids::SeatPool::new(&next.runtime_plugin_id, None, None, None), true, &token, &lock).unwrap(), PreTurnAdmission::Budget(value) if value.ok));
    for attempt in [4, 5] { next.attempt = attempt; let error = f.handles.admit_turn(&next, "agent:a", &wefton_contracts::model_ids::SeatPool::new(&next.runtime_plugin_id, None, None, None), true, &token, &lock).unwrap_err(); assert_eq!(reason(&error), Some(&V::String("budget_limit_reached".into()))); assert_eq!(error.details.get("notice_pending"), Some(&V::Bool(true))); }
    assert_eq!(store.list("budget_reservations", &|_| true).unwrap().len(), 4); lock.release().unwrap();
}

#[test]
#[rustfmt::skip]
fn startup_failure_settlement_allows_fresh_attempt_and_counts_once() {
    let f = fixture(None, false); let state = f.state.as_ref(); let store = state.project_store(PROJECT).unwrap();
    set_policy(state, budget(V::Number(JsonNumber::Unsigned(3))));
    let lock = wefton_state_ports::store::project_lock::ProjectLock::acquire(state.store(), PROJECT).unwrap();
    let req = request("runtime.r"); let token = token_fixture::token(PROJECT, "agent:a");
    let first = f.handles.admit_turn(&req, "agent:a", &wefton_contracts::model_ids::SeatPool::new(&req.runtime_plugin_id, None, None, None), true, &token, &lock).unwrap();
    let PreTurnAdmission::Budget(first_value) = &first else { panic!("budget admission") };
    let first_id = first_value.reservation_id.clone().unwrap();
    lock.release().unwrap();
    assert_eq!(f.handles.refund_start_failure(&req, &first_id), Ok(true));
    assert_eq!(f.handles.refund_start_failure(&req, &first_id), Ok(false));
    let lock = wefton_state_ports::store::project_lock::ProjectLock::acquire(state.store(), PROJECT).unwrap();
    let rows = store.list("budget-attempt-map", &|_| true).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].fields.get("state"), Some(&V::String("not_sent".into())));
    assert_eq!(rows[0].fields.get("reconciled"), Some(&V::Bool(true)));
    let replay = f.handles.admit_turn(&req, "agent:a", &wefton_contracts::model_ids::SeatPool::new(&req.runtime_plugin_id, None, None, None), true, &token, &lock).unwrap_err();
    assert_eq!(reason(&replay), Some(&V::String("budget_attempt_evidence_changed".into())));
    assert!(replay.message.contains("rerun the same session run"), "{replay:?}");
    assert!(replay.message.contains("重新執行同一則訊息的 session run"), "{replay:?}");
    assert_eq!(replay.details.get("message_zh_tw"), Some(&V::String("該輪工作身分已變更或已結清；若該輪從未送出，請重新執行同一則訊息的 session run，或 withdraw 該訊息後重新詢問".into())));
    let mut work2 = token.work().clone(); work2.attempt_id = "w2".into(); work2.turn_id = Some("t2".into()); work2.session_id = "s2".into(); work2.run_id = "run2".into();
    let token2 = wefton_feature_ports::usage::__mint_from_session_grant(PROJECT, "agent:a", &work2);
    let mut req2 = req.clone(); req2.attempt = 2;
    let second = f.handles.admit_turn(&req2, "agent:a", &wefton_contracts::model_ids::SeatPool::new(&req2.runtime_plugin_id, None, None, None), true, &token2, &lock).unwrap();
    let PreTurnAdmission::Budget(second_value) = &second else { panic!("budget admission") };
    let second_id = second_value.reservation_id.clone().unwrap();
    assert_ne!(second_id, first_id);
    assert_eq!(f.handles.admit_turn(&req2, "agent:a", &wefton_contracts::model_ids::SeatPool::new(&req2.runtime_plugin_id, None, None, None), true, &token2, &lock).unwrap(), second);
    let ledger = store.list("budget_reservations", &|_| true).unwrap();
    let reservations: Vec<_> = ledger.iter().filter(|r| r.fields.get("kind") == Some(&V::String("reservation".into()))).collect();
    let refunds: Vec<_> = ledger.iter().filter(|r| r.fields.get("kind") == Some(&V::String("refund".into()))).collect();
    assert_eq!(reservations.len(), 2);
    assert_eq!(refunds.len(), 1);
    assert_eq!(refunds[0].fields.get("reservationId"), Some(&V::String(first_id.clone())));
    let row2 = store.list("budget-attempt-map", &|r| r.fields.get("attempt") == Some(&V::Number(JsonNumber::Unsigned(2)))).unwrap().remove(0);
    store.update("budget-attempt-map", &row2.id, None, &mut |entry| { entry.fields.insert("state".into(), V::String("accepted".into())); Ok(None) }).unwrap();
    lock.release().unwrap();
    let refused = f.handles.refund_start_failure(&req2, &second_id).unwrap_err();
    let lock = wefton_state_ports::store::project_lock::ProjectLock::acquire(state.store(), PROJECT).unwrap();
    assert_eq!(reason(&refused), Some(&V::String("budget_attempt_evidence_changed".into())));
    assert!(refused.message.contains("already settled or delivered"), "{refused:?}");
    assert!(refused.message.contains("預算嘗試已結清或已送達"), "{refused:?}");
    let row2 = store.get("budget-attempt-map", &row2.id).unwrap().unwrap();
    assert_eq!(row2.fields.get("state"), Some(&V::String("accepted".into())));
    assert_eq!(store.list("budget_reservations", &|r| r.fields.get("kind") == Some(&V::String("refund".into()))).unwrap().len(), 1);
    lock.release().unwrap();
}

#[test]
#[rustfmt::skip]
fn stale_attempt_without_reservation_fails_closed() {
    let f = fixture(None, false); let state = f.state.as_ref(); let store = state.project_store(PROJECT).unwrap();
    set_policy(state, budget(V::Number(JsonNumber::Unsigned(3))));
    let lock = wefton_state_ports::store::project_lock::ProjectLock::acquire(state.store(), PROJECT).unwrap();
    let req = request("runtime.r"); let token = token_fixture::token(PROJECT, "agent:a");
    assert!(matches!(f.handles.admit_turn(&req, "agent:a", &wefton_contracts::model_ids::SeatPool::new(&req.runtime_plugin_id, None, None, None), true, &token, &lock).unwrap(), PreTurnAdmission::Budget(value) if value.ok));
    let row = store.list("budget_reservations", &|r| r.fields.get("kind") == Some(&V::String("reservation".into()))).unwrap().remove(0);
    store.delete("budget_reservations", &row.id, Some(row.version)).unwrap();
    let mut work2 = token.work().clone(); work2.attempt_id = "w2".into(); work2.turn_id = Some("t2".into()); work2.session_id = "s2".into(); work2.run_id = "run2".into();
    let token2 = wefton_feature_ports::usage::__mint_from_session_grant(PROJECT, "agent:a", &work2);
    let mut req2 = req.clone(); req2.attempt = 2;
    let error = f.handles.admit_turn(&req2, "agent:a", &wefton_contracts::model_ids::SeatPool::new(&req2.runtime_plugin_id, None, None, None), true, &token2, &lock).unwrap_err();
    assert_eq!(reason(&error), Some(&V::String("budget_reservation_missing".into())));
    assert!(error.message.contains("was not settled"), "{error:?}");
    assert!(error.message.contains("嘗試未結清"), "{error:?}");
    let rows = store.list("budget-attempt-map", &|_| true).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].fields.get("state"), Some(&V::String("new".into())));
    assert_eq!(rows[0].fields.get("reconciled"), Some(&V::Bool(false)));
    lock.release().unwrap();
}

struct UnavailableLauncher(Arc<std::sync::atomic::AtomicUsize>);
#[rustfmt::skip]
impl wefton_feature_ports::isolation::IsolationService for UnavailableLauncher {
    fn authorize_launch(&self, _: &wefton_contracts::platform_records::BackendSpawnRequest) -> Result<wefton_feature_ports::isolation::AuthorizedLaunch, WeftonError> { unreachable!() }
    fn prepare_mount(&self, _: &wefton_feature_ports::isolation::MountPlan) -> Result<wefton_feature_ports::isolation::MountPlan, WeftonError> { unreachable!() }
    fn credential_context(&self, _: &str) -> Result<wefton_contracts::usage_records::UsageLaunchContext, WeftonError> { unreachable!() }
    fn egress_plan(&self, _: &str) -> Result<wefton_feature_ports::isolation::EgressPlan, WeftonError> { unreachable!() }
    fn launch_context(&self, _: &str) -> Result<wefton_contracts::usage_records::UsageLaunchContext, WeftonError> { self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst); Err(WeftonError { code: ErrorCode::Unsupported, message: "launch_context not available in this build".into(), details: BTreeMap::new() }) }
}

#[rustfmt::skip]
fn stale_quota_admits(runtime: &str, expected_calls: usize) {
    use wefton_contracts::usage_records::{UsageBinding, QuotaIdentity, ReadingCompleteness, ResetSemantics, MeasurementBasis};
    use wefton_usage_rules::read_parse::{NormalizedRead, NormalizedWindow};
    let now = UNIX_EPOCH + Duration::from_secs(1_794_873_600);
    let binding = UsageBinding { project_id: PROJECT.into(), runtime_or_route_id: runtime.into(), opaque_source_binding: "source".into(), pool_model_associations: vec![], selected_at: now, assigned_at: None, statuses: BTreeMap::new(), agent_id: Some("a1".into()), current_turn: None, latest_admitted_turn_start: None, configured: true };
    let f = fixture(Some(binding.clone()), true);
    let quota = QuotaIdentity { project_id: PROJECT.into(), runtime_or_route_id: runtime.into(), opaque_source_id: "source".into(), pool: "subscription".into(), window: "weekly".into(), model_scope: None };
    let read = NormalizedRead { windows: vec![NormalizedWindow { quota, used_percent: Some(100.0), remaining_percent: Some(0.0), reset_at_utc: Some(now + Duration::from_secs(7200)), reset_semantics: ResetSemantics::FixedReset, basis: MeasurementBasis::Measured }], completeness: ReadingCompleteness::Complete, missing: vec![], reason: None, stage: None };
    let reads = wefton_usage::read_state::read_state(f.state.clone()); wefton_usage::read_state::record_read(&reads, &binding, &read, now - Duration::from_secs(7200)).unwrap();
    let base = token_fixture::token(PROJECT, "agent:a"); let mut work = base.work().clone(); work.runtime_id = runtime.into();
    let token = wefton_feature_ports::usage::__mint_from_session_grant(PROJECT, "agent:a", &work);
    let lock = wefton_state_ports::store::project_lock::ProjectLock::acquire(f.state.store(), PROJECT).unwrap();
    assert!(matches!(f.handles.admit_turn(&request(runtime), "agent:a", &wefton_contracts::model_ids::SeatPool::new(&request(runtime).runtime_plugin_id, None, None, None), false, &token, &lock).unwrap(), PreTurnAdmission::Budget(value) if value.ok));
    assert_eq!(f.calls.load(std::sync::atomic::Ordering::SeqCst), expected_calls); lock.release().unwrap();
}
#[test]
fn stale_quota_and_unavailable_launcher_admit() {
    stale_quota_admits("meta.muse", 1);
}
#[test]
fn stale_quota_and_unknown_family_admit() {
    stale_quota_admits("vendor.unknown", 0);
}

#[test]
fn runtime_quota_event_records_global_blocked_window() {
    let fixture = fixture(None, false);
    let event = wefton_state_ports::audit::sanitize_audit_event(
        "system",
        "runtime.quota_exhausted",
        &V::Null,
        &V::Null,
        &V::Object(BTreeMap::from([(
            "runtime".into(),
            V::String("openai.codex".into()),
        )])),
        &wefton_foundation::redact::held_value_registry(),
    )
    .unwrap();
    fixture.state.audit().append(&event, &mut |_| {}).unwrap();
    let now = std::time::SystemTime::now() + Duration::from_secs(1);
    for _ in 0..2 {
        let hold = fixture
            .handles
            .quota_before_turn(
                PROJECT,
                "agent:a1",
                &wefton_contracts::model_ids::SeatPool::new("openai.codex", None, None, None),
                false,
                now,
            )
            .unwrap();
        assert!(hold.is_some());
    }
    let rows = fixture
        .state
        .store()
        .list("usage-blocked", &|_| true)
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert!(
        fixture
            .state
            .store()
            .get("usage-blocked", &rows[0].id)
            .unwrap()
            .is_some()
    );
    let audit = fixture.state.audit().read_since(0, &mut |_| {}).unwrap();
    assert!(
        audit
            .iter()
            .any(|event| event.action == "runtime.quota_exhausted")
    );
    assert!(audit.iter().any(|event| event.action == "usage.blocked"));
}

// Observe the real barrier handoff and simulate a slow first pass on
// the host clock independently of the storage reservation's wait time.
struct RelayClock {
    samples: std::sync::mpsc::Sender<Duration>,
    jump: Duration,
}

impl ClockPort for RelayClock {
    fn boot_identity(&self) -> Result<String, WeftonError> {
        NativeClock.boot_identity()
    }

    fn paired_sample(&self) -> Result<wefton_execution_ports::clock::PairedSample, WeftonError> {
        NativeClock.paired_sample()
    }

    fn deadline_after(&self, remaining: Duration) -> Option<std::time::Instant> {
        NativeClock.deadline_after(remaining)
    }

    fn boot_clock_evidence(
        &self,
        operation_id: &str,
    ) -> Result<
        (
            String,
            std::time::SystemTime,
            u64,
            u64,
            wefton_contracts::platform_records::ClockEvidence,
        ),
        WeftonError,
    > {
        NativeClock.boot_clock_evidence(operation_id)
    }

    fn now(&self) -> std::time::SystemTime {
        NativeClock.now()
    }

    fn sleep(&self, ms: u64) {
        NativeClock.sleep(ms);
    }

    fn reconcile_clock(
        &self,
        clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        NativeClock.reconcile_clock(clock)
    }

    fn elapsed_origin(&self) -> Box<dyn Fn() -> Duration + Send + Sync> {
        let elapsed = NativeClock.elapsed_origin();
        let samples = self.samples.clone();
        let jump = self.jump;
        let first = std::sync::atomic::AtomicBool::new(true);
        Box::new(move || {
            let mut value = elapsed();
            if !first.swap(false, std::sync::atomic::Ordering::SeqCst) {
                value += jump;
            }
            samples.send(value).unwrap();
            value
        })
    }
}

#[test]
fn slow_audit_relay_first_step_still_admits_and_relays() {
    admit_after_hold(Duration::from_millis(100), Duration::from_secs(1));
}

#[test]
fn admission_waits_for_half_second_barrier_hold() {
    admit_after_hold(Duration::from_millis(500), Duration::ZERO);
}

#[test]
fn admission_waits_beyond_usage_window_for_session_barrier() {
    admit_after_hold(Duration::from_millis(1250), Duration::ZERO);
}

fn admit_after_hold(hold: Duration, jump: Duration) {
    use std::sync::mpsc::{RecvTimeoutError, channel};

    let (samples, observed) = channel();
    let f = fixture_with_clock(None, false, Arc::new(RelayClock { samples, jump }));
    let state = f.state.as_ref();
    let store = state.project_store(PROJECT).unwrap();
    set_policy(state, budget(V::Number(JsonNumber::Unsigned(3))));
    let acquire = || {
        wefton_state_ports::store::project_lock::ProjectLock::acquire(state.store(), PROJECT)
            .unwrap()
    };
    let req = request("runtime.r");
    let token = token_fixture::token(PROJECT, "agent:a");
    let barrier = f.root.join("locks").join("audit-obligations.lock");
    let options = wefton_state_ports::store::default_lock_options();
    std::thread::scope(|scope| {
        let guard = wefton_storage::st_store::acquire_file_lock(&barrier, &options).unwrap();
        let first = scope.spawn(|| {
            let lock = acquire();
            f.handles.admit_turn(
                &req,
                "agent:a",
                &wefton_contracts::model_ids::SeatPool::new(
                    &req.runtime_plugin_id,
                    None,
                    None,
                    None,
                ),
                true,
                &token,
                &lock,
            )
        });
        let before = observed
            .recv_timeout(options.timeout)
            .expect("first relay step started");
        let probe = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&barrier)
            .unwrap();
        assert!(matches!(
            probe.try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        ));
        let started = std::time::Instant::now();
        assert_eq!(
            observed.recv_timeout(hold),
            Err(RecvTimeoutError::Timeout),
            "relay advanced while the audit lock was held"
        );
        assert!(!first.is_finished(), "admission finished under lock");
        drop(guard);
        let first = first.join().unwrap().unwrap();
        let after = observed
            .try_recv()
            .expect("first relay step acquired the lock");
        assert!(after.saturating_sub(before) >= hold + jump);
        assert!(matches!(&first, PreTurnAdmission::Budget(value) if value.ok));
        assert!(
            started.elapsed() >= hold,
            "first relay step did not wait for the barrier"
        );
    });
    let lock = acquire();
    let mut next = req.clone();
    for attempt in [2, 3] {
        next.attempt = attempt;
        assert!(
            matches!(f.handles.admit_turn(&next, "agent:a", &wefton_contracts::model_ids::SeatPool::new(&next.runtime_plugin_id, None, None, None), true, &token, &lock).unwrap(), PreTurnAdmission::Budget(value) if value.ok)
        );
    }
    next.attempt = 4;
    let error = f
        .handles
        .admit_turn(
            &next,
            "agent:a",
            &wefton_contracts::model_ids::SeatPool::new(&next.runtime_plugin_id, None, None, None),
            true,
            &token,
            &lock,
        )
        .unwrap_err();
    assert_eq!(
        reason(&error),
        Some(&V::String("budget_limit_reached".into()))
    );
    assert_eq!(error.details.get("notice_pending"), Some(&V::Bool(true)));
    assert!(
        store
            .list("audit-obligations", &|_| true)
            .unwrap()
            .is_empty()
    );
    let audit = state.audit().read_since(0, &mut |_| {}).unwrap();
    assert!(audit.iter().any(|event| event.action == "budget.exhausted"));
    lock.release().unwrap();
}

#[test]
fn admission_blocked_beyond_first_pass_bound_returns_deadline() {
    use crate::r5_begin_ask_real::spawn_lock::{Observed, VirtualTimer};
    use wefton_state_ports::store::reservation::Timer;
    let timer = Arc::new(VirtualTimer::default());
    let worker = Arc::new(std::sync::OnceLock::new());
    let f = fixture_with_state(None, false, Arc::new(NativeClock), |inner, root| {
        let (events, _) = std::sync::mpsc::channel();
        Arc::new(Observed {
            inner,
            worker: worker.clone(),
            events,
            first: std::sync::atomic::AtomicBool::new(true),
            path: root.join("locks").join("audit-obligations.lock"),
            timer: Some(timer.clone()),
        })
    });
    let state = f.state.as_ref();
    set_policy(state, budget(V::Number(JsonNumber::Unsigned(3))));
    let barrier = f.root.join("locks").join("audit-obligations.lock");
    let options = wefton_state_ports::store::default_lock_options();
    let guard = wefton_storage::st_store::acquire_file_lock(&barrier, &options).unwrap();
    let error = std::thread::scope(|scope| {
        scope
            .spawn(|| {
                worker.set(std::thread::current().id()).unwrap();
                let lock = wefton_state_ports::store::project_lock::ProjectLock::acquire(
                    state.store(),
                    PROJECT,
                )
                .unwrap();
                let token = token_fixture::token(PROJECT, "agent:a");
                let start = timer.elapsed();
                let error = f
                    .handles
                    .admit_turn(
                        &request("runtime.r"),
                        "agent:a",
                        &wefton_contracts::model_ids::SeatPool::new(
                            &request("runtime.r").runtime_plugin_id,
                            None,
                            None,
                            None,
                        ),
                        true,
                        &token,
                        &lock,
                    )
                    .unwrap_err();
                assert!(
                    (options.timeout..options.timeout + Duration::from_secs(5))
                        .contains(&timer.elapsed().saturating_sub(start))
                );
                error
            })
            .join()
            .unwrap()
    });
    drop(guard);
    assert_eq!(
        reason(&error),
        Some(&V::String("audit_relay_budget_exhausted".into()))
    );
    assert_eq!(error.details["limit"], V::String("deadline".into()));
    assert_eq!(error.details["cleared"], V::Number(JsonNumber::Unsigned(0)));
    assert_eq!(error.details["remaining"], V::Bool(true));
}

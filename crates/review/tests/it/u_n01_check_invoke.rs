#[path = "review_copy_fakes.rs"]
mod shared;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use wefton_contracts::{platform_records as pr, platform_tree_records as tr};
use wefton_execution_ports::{isolation_backend as ib, process as proc};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_review::{verify_checks as checks, verify_exec as exec};
use wefton_state_ports::store::StorePort;
use wefton_state_ports::{filesystem as fs, store as st};

#[rustfmt::skip]
fn abs(name: &str) -> PathBuf {
    if cfg!(windows) { PathBuf::from(format!(r"C:\fixture\{name}")) } else { PathBuf::from(format!("/fixture/{name}")) }
}
struct NoEffects;
#[rustfmt::skip]
impl fs::FilesystemPort for NoEffects {
    fn entry_stat(&self, _: &Path) -> Result<fs::EntryStat, WeftonError> { panic!("entry_stat") }
    fn bound_data_root(&self) -> Result<PathBuf, WeftonError> { Ok(abs("data")) }
    fn real_path(&self, _: &Path) -> Result<PathBuf, WeftonError> { panic!("real_path") }
    fn readable_dir(&self, _: &Path) -> Result<bool, WeftonError> { panic!("readable_dir") }
    fn checked_path(&self, _: &Path, _: bool) -> Result<Box<dyn fs::PinnedEntry>, WeftonError> { panic!("checked_path") }
    fn acquire(&self, _: &fs::AcquisitionRequest) -> Result<Box<dyn fs::FilesystemBoundary>, WeftonError> { panic!("acquire") }
    fn allocate_disposable_copy(&self, _: &fs::AcquisitionRequest, _: &Path, _: &Path) -> Result<fs::DisposableCopy, WeftonError> { panic!("allocate") }
}
#[rustfmt::skip]
impl fs::FilesystemBoundary for NoEffects {
    fn identity(&self) -> fs::EntryIdentity { panic!("identity") }
    fn validate_for_launch(&self) -> Result<(), WeftonError> { panic!("validate") }
    fn lease(&self, _: &Path, _: &fs::LeaseOptions) -> Result<Box<dyn fs::PinnedEntry>, WeftonError> { panic!("lease") }
    fn stat(&self, _: &Path) -> Result<Option<fs::EntryIdentity>, WeftonError> { panic!("stat") }
    fn list(&self, _: &Path) -> Result<Vec<PathBuf>, WeftonError> { panic!("list") }
    fn read(&self, _: &Path) -> Result<Vec<u8>, WeftonError> { panic!("read") }
    fn create_file(&self, _: &Path, _: &[u8], _: u32) -> Result<Box<dyn fs::OwnedEntry>, WeftonError> { panic!("create_file") }
    fn create_directory(&self, _: &Path) -> Result<Box<dyn fs::OwnedEntry>, WeftonError> { panic!("mkdir") }
    fn read_link(&self, _: &Path) -> Result<Option<PathBuf>, WeftonError> { panic!("read_link") }
    fn create_symlink(&self, _: &Path, _: &Path, _: bool) -> Result<(), WeftonError> { panic!("symlink") }
    fn remove_link(&self, _: &Path) -> Result<(), WeftonError> { panic!("remove_link") }
    fn remove_tree(&self, _: &Path) -> Result<(), WeftonError> { panic!("remove_tree") }
    fn acquire_owned(&self, _: &Path, _: &fs::EntryIdentity, _: &str) -> Result<Box<dyn fs::OwnedEntry>, WeftonError> { panic!("acquire_owned") }
    fn new_child_destination(&self, _: &Path) -> Result<Box<dyn fs::RenameDestination>, WeftonError> { panic!("destination") }
    fn close(self: Box<Self>) -> Result<(), WeftonError> { panic!("close") }
}
#[rustfmt::skip]
impl proc::ProcessPort for NoEffects {
    fn wait_exit(&self, _: &tr::ProcessTreeIdentity, _: &pr::PlatformDeadline) -> Result<Option<proc::ChildExit>, WeftonError> { panic!("wait") }
    fn spawn_detached(&self, _: &proc::ProcessSpawnRequest) -> Result<tr::ProcessTreeIdentity, WeftonError> { panic!("spawn_detached") }
    fn spawn(&self, _: &proc::ProcessSpawnRequest) -> Result<proc::ChildHandle, WeftonError> { panic!("spawn") }
    fn check_fresh_identity(&self, _: &tr::TreeLivenessRequest) -> Result<tr::TreeLivenessResult, WeftonError> { panic!("identity") }
    fn sample_activity(&self, _: &tr::ProcessTreeIdentity) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> { panic!("activity") }
    fn close_tree(&self, _: &tr::TreeCloseRequest) -> Result<tr::TreeCloseResult, WeftonError> { panic!("close_tree") }
}
#[rustfmt::skip]
impl ib::IsolationBackend for NoEffects {
    fn engine_command(&self, _: &[String], _: Duration) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> { panic!("engine") }
    fn probe(&self, _: &pr::BackendProbeRequest) -> Result<pr::BackendProbeResult, WeftonError> { panic!("probe") }
    fn spawn(&self, _: &pr::BackendSpawnRequest) -> pr::BackendLaunchResult { panic!("backend spawn") }
    fn network_apply(&self, _: &pr::NetworkApplyRequest) -> Result<ib::NetworkApplyResult, WeftonError> { panic!("network") }
    fn exec_bounded(&self, _: &pr::BoundedExecRequest) -> Result<ib::BoundedExecResult, WeftonError> { panic!("exec") }
    fn run_check(&self, _: &ib::CheckExecutionRequest, _: &dyn wefton_execution_ports::clock::ClockPort, _: &dyn Fn() -> Result<bool, WeftonError>, _: &mut ib::CheckOutputCallback<'_>) -> Result<ib::CheckExecutionResult, WeftonError> { panic!("run_check") }
}
#[rustfmt::skip]
impl wefton_execution_ports::clock::ClockPort for NoEffects {
    fn now(&self) -> std::time::SystemTime { panic!("clock") }
    fn sleep(&self, _: u64) { panic!("sleep") }
    fn reconcile_clock(&self, _: &wefton_contracts::platform_policy_records::OperationClock) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> { panic!("reconcile") }
}
#[rustfmt::skip]
struct State { base: Arc<shared::FakeState>, fs: NoEffects }
#[rustfmt::skip]
impl st::StatePorts for State {
    fn store(&self) -> &dyn st::StorePort { self.base.store() }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort { self.base.audit() }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort { self.base.credentials() }
    fn filesystem(&self) -> &dyn fs::FilesystemPort { &self.fs }
    fn project_store(&self, _: &str) -> Result<&dyn st::StorePort, WeftonError> { panic!("project_store") }
}
#[rustfmt::skip]
fn executor() -> Arc<exec::CheckExecutor> {
    Arc::new(exec::check_executor(Arc::new(NoEffects), Arc::new(NoEffects), Arc::new(NoEffects), None, Arc::new(NoEffects), abs("logs"), Arc::new(NoEffects)))
}
#[rustfmt::skip]
fn refusal(error: WeftonError) {
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "sandboxed verification requires a disposable copy");
    assert_eq!(error.details.get("reason"), Some(&JsonValue::String("sandbox_unavailable".into())));
}
#[rustfmt::skip]
fn request() -> exec::RunChecksRequest {
    exec::RunChecksRequest {
        hidden: None,
            space_id: "space-fixture".into(),
        root: abs("work"), temp_parent: abs("data/tmp"), cwd: ".".into(), timeout_ms: 1000,
        commands: vec![checks::CheckDefinition { name: "lint".into(), argv: vec!["node".into()], timeout_s: 1, sandbox: true, limits: checks::CheckLimitsSpec { wall_s: 1, cpu_s: 1, memory: None, processes: None, write: None, measured_ms: None } }],
        log_dir: "verify".into(), allowed_executables: vec!["node".into()],
        sandbox_work_read_write: false, data_dir: None, project_id: None, refs: vec![], cancel_ref: None,
        cancel_phase: wefton_review::verify_copy_holds::CheckTaskPhase::Reported,
    }
}
#[test]
#[rustfmt::skip]
fn sandbox_stubs_refuse_without_effects() {
    refusal(exec::run_checks(&executor(), &request()).expect_err("sandbox must refuse"));
}
#[rustfmt::skip]
fn verifier(policy: JsonValue) -> checks::CheckVerifier {
    let base = shared::make_state();
    let records = [
        ("tasks", "task", BTreeMap::from([("state".into(), JsonValue::String("REPORTED".into())), ("projectId".into(), JsonValue::String("project".into())), ("assignee".into(), JsonValue::String("agent".into()))])),
        ("projects", "project", BTreeMap::from([("policy".into(), policy)])),
        ("agents", "agent", BTreeMap::from([("worktree".into(), JsonValue::String(abs("work").to_string_lossy().into_owned()))])),
    ];
    for (collection, id, fields) in records {
        base.store.insert(collection, &st::InsertRecord { id: id.into(), fields }).expect("insert");
    }
    checks::check_verifier(Arc::new(State { base, fs: NoEffects }), executor())
}
#[test]
#[rustfmt::skip]
fn defined_sandbox_propagates_executor_refusal() {
    let definition = JsonValue::Object(BTreeMap::from([("argv".into(), JsonValue::Array(vec![JsonValue::String("node".into())]))]));
    let policy = JsonValue::Object(BTreeMap::from([
        ("sandbox_checks".into(), JsonValue::Object(BTreeMap::from([("lint".into(), definition)]))),
        ("requiredChecks".into(), JsonValue::Array(vec![JsonValue::String("lint".into())])),
    ]));
    refusal(checks::verify_checks_step(&verifier(policy), "task", None).expect_err("sandbox must refuse"));
}
#[test]
#[rustfmt::skip]
fn undefined_required_check_is_unavailable() {
    let policy = JsonValue::Object(BTreeMap::from([("requiredChecks".into(), JsonValue::Array(vec![JsonValue::String("missing".into())]))]));
    let result = checks::verify_checks_step(&verifier(policy), "task", None).expect("undefined check");
    assert_eq!(result.outcome, checks::CheckStepOutcome::Unavailable);
    assert_eq!(result.evidence.len(), 1);
    assert_eq!(result.evidence[0].name, "missing");
    assert!(result.evidence[0].spawn_error.as_deref().unwrap().contains("未指定檢查「missing」的指令"));
    assert_eq!(result.evidence[0].isolation, exec::CheckIsolation::Process);
    assert!(result.evidence[0].infra_error);
}

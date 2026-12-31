#[path = "review_copy_fakes.rs"]
mod shared;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use wefton_contracts::{platform_records as pr, platform_tree_records as tr};
use wefton_execution_ports::{isolation_backend as ib, process as proc};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_review::{verify_checks as checks, verify_copy_holds as holds, verify_exec as exec};
use wefton_state_ports::filesystem::FilesystemPort as _;
use wefton_state_ports::store::StorePort;
use wefton_state_ports::{filesystem as fs, store as st};

fn io_error(message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: message.into(),
        details: BTreeMap::new(),
    }
}

struct Idle;
#[rustfmt::skip]
impl proc::ProcessPort for Idle {
    fn wait_exit(&self, _: &tr::ProcessTreeIdentity, _: &pr::PlatformDeadline) -> Result<Option<proc::ChildExit>, WeftonError> { panic!("wait") }
    fn spawn_detached(&self, _: &proc::ProcessSpawnRequest) -> Result<tr::ProcessTreeIdentity, WeftonError> { panic!("spawn_detached") }
    fn spawn(&self, _: &proc::ProcessSpawnRequest) -> Result<proc::ChildHandle, WeftonError> { panic!("spawn") }
    fn check_fresh_identity(&self, _: &tr::TreeLivenessRequest) -> Result<tr::TreeLivenessResult, WeftonError> { panic!("identity") }
    fn sample_activity(&self, _: &tr::ProcessTreeIdentity) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> { panic!("activity") }
    fn close_tree(&self, _: &tr::TreeCloseRequest) -> Result<tr::TreeCloseResult, WeftonError> { panic!("close_tree") }
}

struct Seen {
    copy_path: PathBuf,
    had_marker: bool,
    kind: ib::CheckSandboxKind,
    run_id: String,
}

struct FakeBackend {
    exit: i32,
    /// The second run of a check exits 0.
    flaky: AtomicBool,
    /// Upcoming runs refused as never started (a failing setup).
    refuse_first: AtomicUsize,
    seen: Mutex<Vec<Seen>>,
    close_task: Option<Arc<shared::FakeState>>,
    polled: Mutex<Vec<bool>>,
    unconfirmed: AtomicBool,
    ledger: Mutex<Option<Arc<dyn holds::CopyHoldLedger>>>,
    launch_holds: Mutex<Vec<Vec<holds::CopyHoldRecord>>>,
}

struct FlagClosure(Arc<AtomicBool>);
impl holds::CheckClosureSource for FlagClosure {
    fn closure_confirmed(&self, _: &holds::CopyHoldRecord) -> Result<bool, WeftonError> {
        Ok(self.0.load(Ordering::SeqCst))
    }
}

struct DownLedger(Arc<dyn holds::CopyHoldLedger>);
impl holds::CopyHoldLedger for DownLedger {
    fn record(&self, _: &holds::CopyHoldRecord) -> Result<(), WeftonError> {
        Err(io_error("hold ledger down"))
    }
    fn pending(&self) -> Result<Vec<holds::CopyHoldRecord>, WeftonError> {
        self.0.pending()
    }
    fn clear(&self, id: &str) -> Result<(), WeftonError> {
        self.0.clear(id)
    }
}

fn backend_result(kind: ib::CheckSandboxKind, exit: i32) -> ib::CheckExecutionResult {
    let scope = pr::PlatformScope {
        os: "fixture".into(),
        user_identity: "owner".into(),
        data_dir_identity: "data".into(),
        project_id: None,
    };
    let tree = tr::ProcessTreeIdentity {
        interface_revision: "1".into(),
        schema_version: 1,
        request_id: "check".into(),
        scope: scope.clone(),
        reason_code: String::new(),
        tree_id: "tree".into(),
        work_identity_ref: "copy".into(),
        owner_epoch: 1,
        boot_identity: "boot".into(),
        root_pid: 1,
        root_start_identity: "start".into(),
        supervision_ref: "scope".into(),
        supervision_mechanism: tr::SupervisionMechanism::Job,
        assignment_status: tr::AssignmentStatus::NotApplicable,
        mechanism_evidence_ref: "proof".into(),
        lifecycle_claim_ref: "claim".into(),
        backend_invocation_id: "invocation".into(),
        launch_version_ref: "launch".into(),
        created_at: std::time::UNIX_EPOCH,
        last_verified_at: std::time::UNIX_EPOCH,
    };
    let close = tr::TreeCloseResult {
        interface_revision: "1".into(),
        schema_version: 1,
        request_id: "check".into(),
        scope,
        reason_code: String::new(),
        status: tr::TreeCloseStatus::VerifiedDead,
        tree_id: "tree".into(),
        verified_scopes: vec!["tree".into()],
        unconfirmed_scopes: vec![],
        exit_code: Some(exit),
        signal: None,
        pending_operation_id: None,
    };
    ib::CheckExecutionResult {
        facts: None,
        applied: None,
        kind,
        started_at: Some(std::time::UNIX_EPOCH),
        tree: Some(tree),
        closure: Some(close),
        exit: Some(proc::ChildExit {
            exit_code: Some(exit),
            signal: None,
        }),
        timed_out: false,
        cancelled: false,
        error: None,
    }
}

#[rustfmt::skip]
impl ib::IsolationBackend for FakeBackend {
    fn engine_command(&self, _: &[String], _: Duration) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> { panic!("engine") }
    fn probe(&self, _: &pr::BackendProbeRequest) -> Result<pr::BackendProbeResult, WeftonError> { panic!("probe") }
    fn spawn(&self, _: &pr::BackendSpawnRequest) -> pr::BackendLaunchResult { panic!("backend spawn") }
    fn network_apply(&self, _: &pr::NetworkApplyRequest) -> Result<ib::NetworkApplyResult, WeftonError> { panic!("network") }
    fn exec_bounded(&self, _: &pr::BoundedExecRequest) -> Result<ib::BoundedExecResult, WeftonError> { panic!("exec") }
    fn run_check(&self, request: &ib::CheckExecutionRequest, _: &dyn wefton_execution_ports::clock::ClockPort, cancel: &dyn Fn() -> Result<bool, WeftonError>, on_output: &mut ib::CheckOutputCallback<'_>) -> Result<ib::CheckExecutionResult, WeftonError> {
        if let Some(ledger) = self.ledger.lock().unwrap().as_ref() {
            self.launch_holds.lock().unwrap().push(ledger.pending()?);
        }
        self.seen.lock().unwrap().push(Seen {
            copy_path: request.copy_path.clone(),
            had_marker: request.copy_path.join("marker.txt").is_file(),
            kind: request.kind.clone(),
            run_id: request.run_id.clone(),
        });
        if self.refuse_first.load(Ordering::SeqCst) > 0 {
            self.refuse_first.fetch_sub(1, Ordering::SeqCst);
            return Err(WeftonError {
                code: ErrorCode::Unsupported,
                message: "fixture setup failed".into(),
                details: BTreeMap::from([(
                    "reason".into(),
                    JsonValue::String("sandbox_unavailable".into()),
                )]),
            });
        }
        std::fs::write(request.copy_path.join("scratch.txt"), b"written inside the copy").unwrap();
        on_output(false, b"check output line\n")?;
        if let Some(state) = &self.close_task {
            state.store.update("tasks", "task", None, &mut |row| {
                let mut updated = row.clone();
                updated.fields.insert("state".into(), JsonValue::String("CLOSED".into()));
                Ok(Some(updated))
            }).expect("close task");
        }
        let cancelled = cancel()?;
        self.polled.lock().unwrap().push(cancelled);
        let again = self.seen.lock().unwrap().len() > 1 && self.flaky.load(Ordering::SeqCst);
        let mut result = backend_result(request.kind.clone(), if again { 0 } else { self.exit });
        result.cancelled = cancelled;
        if let (true, Some(close)) = (
            self.unconfirmed.load(Ordering::SeqCst),
            result.closure.as_mut(),
        ) {
            close.verified_scopes.clear();
            close.unconfirmed_scopes = vec!["tree".into()];
        }
        Ok(result)
    }
}

struct CopyFs {
    data: PathBuf,
    inner: shared::FakeFilesystem,
    refuse_release: Arc<AtomicBool>,
}
struct RemoveDir(PathBuf, Arc<AtomicBool>);
impl fs::DisposableCopyCleanup for RemoveDir {
    fn release(&mut self) -> Result<(), WeftonError> {
        if self.1.load(Ordering::SeqCst) {
            return Err(io_error("remove copy refused"));
        }
        match std::fs::remove_dir_all(&self.0) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err(io_error("remove copy failed")),
        }
    }
}
fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}
#[rustfmt::skip]
impl fs::FilesystemPort for CopyFs {
    fn bound_data_root(&self) -> Result<PathBuf, WeftonError> { Ok(self.data.clone()) }
    fn entry_stat(&self, path: &Path) -> Result<fs::EntryStat, WeftonError> { self.inner.entry_stat(path) }
    fn real_path(&self, path: &Path) -> Result<PathBuf, WeftonError> {
        if path == Path::new(".") { Ok(self.data.clone()) } else { self.inner.real_path(path) }
    }
    fn readable_dir(&self, path: &Path) -> Result<bool, WeftonError> { self.inner.readable_dir(path) }
    fn probe_path(&self, path: &Path) -> Result<Option<(PathBuf, bool)>, WeftonError> {
        Ok(path.exists().then(|| (path.to_path_buf(), path.is_dir())))
    }
    fn checked_path(&self, path: &Path, allow_missing: bool) -> Result<Box<dyn fs::PinnedEntry>, WeftonError> { self.inner.checked_path(path, allow_missing) }
    fn acquire(&self, request: &fs::AcquisitionRequest) -> Result<Box<dyn fs::FilesystemBoundary>, WeftonError> { self.inner.acquire(request) }
    fn allocate_disposable_copy(&self, source: &fs::AcquisitionRequest, _: &Path, parent: &Path) -> Result<fs::DisposableCopy, WeftonError> {
        std::fs::create_dir_all(parent).expect("copy parent");
        let dest = shared::create_test_dir(parent, "copy");
        let copy = fs::disposable_copy(dest.clone(), Box::new(RemoveDir(dest, self.refuse_release.clone())));
        copy_tree(&source.registered_source, fs::disposable_copy_path(&copy));
        Ok(copy)
    }
}

#[rustfmt::skip]
struct State { base: Arc<shared::FakeState>, fs: CopyFs }
#[rustfmt::skip]
impl st::StatePorts for State {
    fn store(&self) -> &dyn st::StorePort { self.base.store() }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort { self.base.audit() }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort { self.base.credentials() }
    fn filesystem(&self) -> &dyn fs::FilesystemPort { &self.fs }
    fn project_store(&self, _: &str) -> Result<&dyn st::StorePort, WeftonError> { panic!("project_store") }
}

fn probe(
    status: pr::BackendProbeStatus,
    level: pr::EnforcementCapabilityLevel,
) -> pr::BackendProbeResult {
    pr::BackendProbeResult {
        interface_revision: "1".into(),
        schema_version: 1,
        request_id: "probe".into(),
        scope: pr::PlatformScope {
            os: "fixture".into(),
            user_identity: "owner".into(),
            data_dir_identity: "data".into(),
            project_id: None,
        },
        reason_code: String::new(),
        status,
        backend_id: "fixture".into(),
        observed_integration: None,
        os_version: None,
        interactive_session: pr::InteractiveSessionStatus::Present,
        capabilities: vec![pr::EnforcementCapabilityEvidence {
            name: "namespaces".into(),
            level,
            evidence_ref: "proof".into(),
            preserved_gpu_semantics: vec![],
        }],
        observed_at: std::time::UNIX_EPOCH,
        fix_keys: vec![],
    }
}

fn capable_probe() -> pr::BackendProbeResult {
    probe(
        pr::BackendProbeStatus::Supported,
        pr::EnforcementCapabilityLevel::Native,
    )
}

struct World {
    live: shared::FreshDir,
    data: shared::FreshDir,
    backend: Arc<FakeBackend>,
    verifier: checks::CheckVerifier,
    state: Arc<shared::FakeState>,
    refuse_release: Arc<AtomicBool>,
    ledger: Arc<dyn holds::CopyHoldLedger>,
    closure: Arc<AtomicBool>,
}

#[derive(Clone, Copy, PartialEq)]
enum Shape {
    Sandboxed,
    HostDefinition,
    Recovering,
    LedgerDown,
}

impl World {
    fn new(exit: i32, probe: Option<pr::BackendProbeResult>) -> World {
        World::build(exit, probe, Shape::Sandboxed)
    }

    fn build(exit: i32, probe: Option<pr::BackendProbeResult>, shape: Shape) -> World {
        let live = shared::fresh_dir("r12-live");
        std::fs::write(live.join("marker.txt"), b"live tree").unwrap();
        std::fs::create_dir_all(live.join("src")).unwrap();
        std::fs::write(live.join("src/app.js"), b"console.log(1)").unwrap();
        let data = shared::fresh_dir("r12-data");
        let logs = data.join("logs");
        std::fs::create_dir_all(logs.join("verify")).unwrap();
        let refuse_release = Arc::new(AtomicBool::new(false));
        let ports = |data: &Path| CopyFs {
            data: data.to_path_buf(),
            inner: shared::FakeFilesystem,
            refuse_release: refuse_release.clone(),
        };
        let state = shared::make_state();
        let pinned = ports(&data).checked_path(&logs, false).expect("logs");
        let artifact_root = ports(&data)
            .acquire(&fs::AcquisitionRequest {
                registered_source: logs.clone(),
                authorized_identity: pinned.identity().expect("logs identity"),
            })
            .expect("artifact root");
        let backend = Arc::new(FakeBackend {
            exit,
            flaky: AtomicBool::new(false),
            refuse_first: AtomicUsize::new(0),
            seen: Mutex::new(Vec::new()),
            close_task: (shape == Shape::Recovering).then(|| state.clone()),
            polled: Mutex::new(Vec::new()),
            unconfirmed: AtomicBool::new(false),
            ledger: Mutex::new(None),
            launch_holds: Mutex::new(Vec::new()),
        });
        let ports_state: Arc<dyn st::StatePorts> = Arc::new(State {
            base: state.clone(),
            fs: ports(&data),
        });
        let ledger: Arc<dyn holds::CopyHoldLedger> =
            Arc::new(holds::StateCopyHolds::new(ports_state.clone()));
        *backend.ledger.lock().unwrap() = Some(ledger.clone());
        let closure = Arc::new(AtomicBool::new(false));
        let bound: Arc<dyn holds::CopyHoldLedger> = if shape == Shape::LedgerDown {
            Arc::new(DownLedger(ledger.clone()))
        } else {
            ledger.clone()
        };
        let mut executor = exec::check_executor(
            Arc::new(Idle),
            backend.clone(),
            Arc::new(ports(&data)),
            probe,
            Arc::from(artifact_root),
            logs,
            Arc::new(shared::FakeClock),
        );
        if shape != Shape::HostDefinition {
            executor = executor
                .with_cancel_source(Arc::new(holds::TaskCancelSource::new(ports_state.clone())))
                .with_hold_ledger(bound)
                .with_closure_source(Arc::new(FlagClosure(closure.clone())));
        }
        let check_key = if shape == Shape::HostDefinition {
            "checks"
        } else {
            "sandbox_checks"
        };
        let policy = JsonValue::Object(BTreeMap::from([
            (
                check_key.into(),
                JsonValue::Object(BTreeMap::from([(
                    "lint".into(),
                    JsonValue::Object(BTreeMap::from([(
                        "argv".into(),
                        JsonValue::Array(vec![JsonValue::String("sh".into())]),
                    )])),
                )])),
            ),
            (
                "requiredChecks".into(),
                JsonValue::Array(vec![JsonValue::String("lint".into())]),
            ),
        ]));
        let records = [
            (
                "tasks",
                "task",
                BTreeMap::from([
                    ("state".into(), JsonValue::String("REPORTED".into())),
                    ("projectId".into(), JsonValue::String("project".into())),
                    ("assignee".into(), JsonValue::String("agent".into())),
                ]),
            ),
            (
                "projects",
                "project",
                BTreeMap::from([("policy".into(), policy)]),
            ),
            (
                "agents",
                "agent",
                BTreeMap::from([(
                    "worktree".into(),
                    JsonValue::String(live.to_string_lossy().into_owned()),
                )]),
            ),
        ];
        for (collection, id, fields) in records {
            state
                .store
                .insert(
                    collection,
                    &st::InsertRecord {
                        id: id.into(),
                        fields,
                    },
                )
                .expect("insert");
        }
        let verifier = checks::check_verifier(ports_state, Arc::new(executor));
        World {
            live,
            data,
            backend,
            verifier,
            state,
            refuse_release,
            ledger,
            closure,
        }
    }

    fn run(&self) -> Result<checks::CheckStepResult, WeftonError> {
        checks::verify_checks_step(&self.verifier, "task", None)
    }

    fn live_files(&self) -> Vec<String> {
        let mut names = Vec::new();
        collect(&self.live, &self.live, &mut names);
        names.sort();
        names
    }

    fn copies_left(&self) -> Vec<String> {
        std::fs::read_dir(self.data.join("tmp"))
            .map(|entries| {
                entries
                    .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default()
    }
}

fn collect(root: &Path, dir: &Path, names: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect(root, &path, names);
        } else {
            let relative = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .into_owned();
            names.push(format!(
                "{relative}={}",
                std::fs::read_to_string(&path).unwrap()
            ));
        }
    }
}

#[test]
fn r12_sandboxed_check_runs_on_copy_not_live_tree() {
    let world = World::new(0, Some(capable_probe()));
    let before = world.live_files();
    let result = world.run().expect("sandboxed check runs");
    assert_eq!(result.outcome, checks::CheckStepOutcome::Passed);
    let seen = world.backend.seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_ne!(seen[0].copy_path, world.live.path());
    assert!(!seen[0].copy_path.starts_with(&world.live));
    assert!(seen[0].copy_path.starts_with(world.data.join("tmp")));
    assert!(seen[0].had_marker, "the copy held the live tree contents");
    assert_eq!(seen[0].kind, ib::CheckSandboxKind::Native);
    assert_eq!(world.live_files(), before, "the live tree is unchanged");
    assert!(!world.live.join("scratch.txt").exists());
    assert!(world.copies_left().is_empty(), "the copy is removed");
}

#[test]
fn r12_copy_removed_after_failing_check() {
    let world = World::new(3, Some(capable_probe()));
    let before = world.live_files();
    let result = world.run().expect("a failing check is a result");
    assert_eq!(result.outcome, checks::CheckStepOutcome::Failed);
    assert_eq!(result.evidence[0].exit_code, Some(3));
    assert_eq!(
        world.backend.seen.lock().unwrap().len(),
        2,
        "a red check is run once more, alone"
    );
    assert!(
        world.copies_left().is_empty(),
        "the copy is removed after a failing check"
    );
    assert_eq!(world.live_files(), before);
}

#[test]
fn a_check_that_passes_when_run_once_more_is_recorded_as_unstable() {
    let world = World::new(3, Some(capable_probe()));
    world.backend.flaky.store(true, Ordering::SeqCst);
    let result = world.run().expect("the check is a result");
    assert_eq!(result.outcome, checks::CheckStepOutcome::Passed);
    assert_eq!(world.backend.seen.lock().unwrap().len(), 2);
    let task = world.state.store.get("tasks", "task").unwrap().unwrap();
    let JsonValue::Object(evidence) = &task.fields["runnerEvidence"] else {
        panic!("no runner evidence");
    };
    assert_eq!(
        evidence["unstable"],
        JsonValue::Array(vec![JsonValue::String("lint".into())])
    );
}

#[test]
fn r12_unstarted_setup_is_retried_once_then_surfaces() {
    // A sandbox that never started is tried once more on a fresh copy;
    // a lasting setup failure surfaces after the second refusal.
    let world = World::new(0, Some(capable_probe()));
    world.backend.refuse_first.store(2, Ordering::SeqCst);
    let error = world.run().expect_err("two refusals surface");
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(world.backend.seen.lock().unwrap().len(), 2);
}

#[test]
fn r12_unstarted_setup_heals_invisibly_on_retry() {
    let world = World::new(0, Some(capable_probe()));
    world.backend.refuse_first.store(1, Ordering::SeqCst);
    let result = world.run().expect("the retry heals");
    assert_eq!(result.outcome, checks::CheckStepOutcome::Passed);
    assert_eq!(world.backend.seen.lock().unwrap().len(), 2);
}

#[test]
fn r12_admission_refuses_without_backend() {
    let unusable = [
        None,
        Some(probe(
            pr::BackendProbeStatus::Unconfirmed,
            pr::EnforcementCapabilityLevel::Native,
        )),
        Some(probe(
            pr::BackendProbeStatus::Unsupported,
            pr::EnforcementCapabilityLevel::Native,
        )),
        Some(probe(
            pr::BackendProbeStatus::Supported,
            pr::EnforcementCapabilityLevel::Absent,
        )),
    ];
    for candidate in unusable {
        let world = World::new(0, candidate);
        let error = world.run().expect_err("admission refuses");
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert_eq!(
            error.message,
            "sandboxed verification requires a disposable copy"
        );
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("sandbox_unavailable".into()))
        );
        assert!(error.details.contains_key("admission"));
        assert!(
            world.backend.seen.lock().unwrap().is_empty(),
            "nothing executed"
        );
        assert!(world.copies_left().is_empty(), "no copy was allocated");
        assert!(
            !world.live.join("scratch.txt").exists(),
            "never the live tree"
        );
    }
}

#[test]
fn r12_evidence_has_exit_log_hash() {
    let world = World::new(0, Some(capable_probe()));
    let result = world.run().expect("sandboxed check runs");
    let row = &result.evidence[0];
    assert_eq!(row.name, "lint");
    assert_eq!(row.exit_code, Some(0));
    assert_eq!(row.isolation, exec::CheckIsolation::Native);
    assert!(!row.infra_error);
    assert_eq!(row.log_sha256.len(), 64);
    let log = std::fs::read(&row.log_path).expect("capped log committed");
    assert_eq!(log, b"check output line\n");
    let task = world
        .state
        .store
        .get("tasks", "task")
        .unwrap()
        .expect("task");
    let Some(JsonValue::Array(rows)) = task.fields.get("checks") else {
        panic!("checks not stored");
    };
    let JsonValue::Object(stored) = &rows[0] else {
        panic!("row")
    };
    assert_eq!(
        stored.get("exitCode"),
        Some(&JsonValue::Number(
            wefton_foundation::core_error::JsonNumber::Signed(0)
        ))
    );
    assert_eq!(
        stored.get("argv"),
        Some(&JsonValue::Array(
            row.argv.iter().cloned().map(JsonValue::String).collect()
        ))
    );
    assert_eq!(
        stored.get("logSha256"),
        Some(&JsonValue::String(row.log_sha256.clone()))
    );
    let Some(JsonValue::String(source)) = stored.get("sourceHash") else {
        panic!("source hash not stored");
    };
    assert_eq!(source.len(), 64);
    let Some(JsonValue::Object(summary)) = task.fields.get("runnerEvidence") else {
        panic!("runnerEvidence not stored");
    };
    assert_eq!(
        summary.get("outcome"),
        Some(&JsonValue::String("passed".into()))
    );
}

#[test]
fn r12_host_check_definition_refused_before_any_execution() {
    let world = World::build(0, Some(capable_probe()), Shape::HostDefinition);
    let before = world.live_files();
    let error = world.run().expect_err("host definition refused");
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("host_check_refused".into()))
    );
    assert_eq!(
        error.details.get("check"),
        Some(&JsonValue::String("lint".into()))
    );
    assert!(world.backend.seen.lock().unwrap().is_empty());
    assert!(world.copies_left().is_empty());
    assert_eq!(world.live_files(), before);
}

#[test]
fn r12_cancelled_task_stops_the_check_and_removes_the_copy() {
    let world = World::build(0, Some(capable_probe()), Shape::Recovering);
    let result = world.run();
    assert_eq!(
        *world.backend.polled.lock().unwrap(),
        vec![true],
        "the real cancel source saw the closed task"
    );
    assert!(
        !matches!(&result, Ok(r) if r.outcome == checks::CheckStepOutcome::Passed),
        "a cancelled run is never a pass"
    );
    assert!(
        world.copies_left().is_empty(),
        "the copy is deleted on cancellation"
    );
    assert!(world.ledger.pending().unwrap().is_empty());
}

#[test]
fn precheck_and_report_checks_cancel_when_their_phase_changes() {
    use holds::{CheckCancelSource, CheckTaskPhase, TaskCancelSource};
    let world = World::new(0, Some(capable_probe()));
    let source = TaskCancelSource::new(world.state.clone());
    assert!(!source.cancelled("task", CheckTaskPhase::Reported).unwrap());
    assert!(
        source
            .cancelled("task", CheckTaskPhase::BeforeReport)
            .unwrap()
    );
    for state in ["ASSIGNED", "IN_PROGRESS"] {
        world
            .state
            .store
            .update("tasks", "task", None, &mut |row| {
                row.fields
                    .insert("state".into(), JsonValue::String(state.into()));
                Ok(Some(row.clone()))
            })
            .unwrap();
        assert!(
            !source
                .cancelled("task", CheckTaskPhase::BeforeReport)
                .unwrap()
        );
        assert!(source.cancelled("task", CheckTaskPhase::Reported).unwrap());
    }
    world
        .state
        .store
        .update("tasks", "task", None, &mut |row| {
            row.fields
                .insert("state".into(), JsonValue::String("CANCELLED".into()));
            Ok(Some(row.clone()))
        })
        .unwrap();
    assert!(
        source
            .cancelled("task", CheckTaskPhase::BeforeReport)
            .unwrap()
    );
    assert!(source.cancelled("task", CheckTaskPhase::Reported).unwrap());
    assert!(
        source
            .cancelled("missing", CheckTaskPhase::BeforeReport)
            .unwrap()
    );
}

#[test]
fn r12_running_check_is_not_cancelled_while_the_task_is_reported() {
    let world = World::new(0, Some(capable_probe()));
    let result = world.run().expect("runs");
    assert_eq!(result.outcome, checks::CheckStepOutcome::Passed);
    assert_eq!(*world.backend.polled.lock().unwrap(), vec![false]);
}

#[test]
fn r12_failed_cleanup_is_recorded_and_reconciled_by_the_next_run() {
    let world = World::new(0, Some(capable_probe()));
    world.refuse_release.store(true, Ordering::SeqCst);
    let error = world.run().expect_err("cleanup failure is reported");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(
            "verification_copy_release_failed".into()
        ))
    );
    let pending = world.ledger.pending().unwrap();
    assert_eq!(pending.len(), 1, "the failed cleanup is a durable hold");
    assert_eq!(pending[0].reason, "release-failed");
    assert!(pending[0].path.is_dir(), "the held copy still exists");
    assert_eq!(world.copies_left().len(), 1);
    world.refuse_release.store(false, Ordering::SeqCst);
    let result = world.run().expect("second run");
    assert_eq!(result.outcome, checks::CheckStepOutcome::Passed);
    assert!(world.ledger.pending().unwrap().is_empty(), "hold cleared");
    assert!(!pending[0].path.exists(), "the held copy is deleted");
    assert!(world.copies_left().is_empty());
}

#[test]
fn r12_unconfirmed_closure_is_recorded_and_reconciled() {
    let world = World::new(0, Some(capable_probe()));
    world.backend.unconfirmed.store(true, Ordering::SeqCst);
    let error = world.run().expect_err("unconfirmed cleanup is an error");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(
            "verification_cleanup_unconfirmed".into()
        ))
    );
    let pending = world.ledger.pending().unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].reason, "cleanup-unconfirmed");
    assert_eq!(pending[0].cancel_ref.as_deref(), Some("task"));
    world.backend.unconfirmed.store(false, Ordering::SeqCst);
    world.closure.store(true, Ordering::SeqCst);
    world.run().expect("second run");
    assert!(world.ledger.pending().unwrap().is_empty());
    assert!(world.copies_left().is_empty());
}

fn held_copy(world: &World) -> holds::CopyHoldRecord {
    let pending = world.ledger.pending().unwrap();
    assert_eq!(pending.len(), 1, "exactly one hold");
    pending[0].clone()
}

#[test]
fn r12_hold_deletes_only_the_copy_it_recorded() {
    let world = World::new(0, Some(capable_probe()));
    world.refuse_release.store(true, Ordering::SeqCst);
    world.run().expect_err("cleanup failure is reported");
    let hold = held_copy(&world);
    assert!(hold.identity.is_some(), "the hold carries the identity");
    let aside = hold.path.with_extension("aside");
    std::fs::rename(&hold.path, &aside).unwrap();
    std::fs::create_dir_all(&hold.path).unwrap();
    std::fs::write(hold.path.join("stranger.txt"), b"not ours").unwrap();
    world.refuse_release.store(false, Ordering::SeqCst);
    world.run().expect("the run itself passes");
    assert!(
        hold.path.join("stranger.txt").is_file(),
        "a different entry at the path is never deleted"
    );
    assert_eq!(held_copy(&world).id, hold.id, "the hold stays");
    std::fs::remove_dir_all(&hold.path).unwrap();
    std::fs::rename(&aside, &hold.path).unwrap();
    world.run().expect("third run");
    assert!(!hold.path.exists(), "the recorded copy is deleted");
    assert!(world.ledger.pending().unwrap().is_empty());
}

#[test]
fn r12_hold_without_identity_is_never_deleted() {
    let world = World::new(0, Some(capable_probe()));
    let stray = world.data.join("tmp").join("copy-legacy-0");
    std::fs::create_dir_all(&stray).unwrap();
    std::fs::write(stray.join("keep.txt"), b"keep").unwrap();
    world
        .ledger
        .record(&holds::CopyHoldRecord::new(
            stray.clone(),
            "release-failed",
            None,
        ))
        .unwrap();
    world.run().expect("run");
    assert!(stray.join("keep.txt").is_file());
    assert_eq!(held_copy(&world).path, stray);
}

#[test]
fn r12_unconfirmed_hold_is_retried_only_after_closure_is_confirmed() {
    let world = World::new(0, Some(capable_probe()));
    world.backend.unconfirmed.store(true, Ordering::SeqCst);
    world.run().expect_err("unconfirmed cleanup is an error");
    let hold = held_copy(&world);
    assert_eq!(hold.reason, "cleanup-unconfirmed");
    world.backend.unconfirmed.store(false, Ordering::SeqCst);
    world.run().expect("second run passes");
    assert!(hold.path.is_dir(), "no closure confirmation, no delete");
    assert_eq!(held_copy(&world).id, hold.id, "the hold stays");
    world.closure.store(true, Ordering::SeqCst);
    world.run().expect("third run");
    assert!(!hold.path.exists(), "confirmed closure frees the copy");
    assert!(world.ledger.pending().unwrap().is_empty());
}

#[test]
fn r12_hold_ledger_is_bounded() {
    let world = World::new(0, Some(capable_probe()));
    let parent = world.data.join("tmp");
    let hold =
        |name: String, reason: &str| holds::CopyHoldRecord::new(parent.join(name), reason, None);
    for index in 0..holds::MAX_PENDING_HOLDS {
        // A row whose folder is gone is retired, so these folders exist.
        std::fs::create_dir_all(parent.join(format!("fill-{index}"))).unwrap();
        world
            .ledger
            .record(&hold(format!("fill-{index}"), "running"))
            .expect("below the cap");
    }
    let error = world
        .ledger
        .record(&hold("fill-extra".into(), "running"))
        .expect_err("a new hold beyond the cap is refused");
    assert_eq!(error.code, ErrorCode::LimitExceeded);
    world
        .ledger
        .record(&hold("fill-0".into(), "release-failed"))
        .expect("an existing hold can still change reason");
    let error = world.run().expect_err("a full ledger refuses a new copy");
    assert_eq!(error.code, ErrorCode::LimitExceeded);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("copy_hold_ledger_full".into()))
    );
    assert!(world.backend.seen.lock().unwrap().is_empty());
    assert_eq!(
        world.copies_left().len(),
        holds::MAX_PENDING_HOLDS,
        "no copy was allocated"
    );
}

#[test]
fn r12_concurrent_hold_writes_cannot_exceed_capacity() {
    let world = World::new(0, Some(capable_probe()));
    let parent = world.data.join("tmp");
    for index in 0..holds::MAX_PENDING_HOLDS - 1 {
        world
            .ledger
            .record(&holds::CopyHoldRecord::new(
                parent.join(format!("concurrent-fill-{index}")),
                "running",
                None,
            ))
            .unwrap();
    }
    let barrier = Arc::new(std::sync::Barrier::new(8));
    let writers = (0..8)
        .map(|index| {
            let ledger = world.ledger.clone();
            let barrier = barrier.clone();
            let record = holds::CopyHoldRecord::new(
                parent.join(format!("concurrent-extra-{index}")),
                "running",
                None,
            );
            std::thread::spawn(move || {
                barrier.wait();
                ledger.record(&record)
            })
        })
        .collect::<Vec<_>>();
    let results = writers
        .into_iter()
        .map(|writer| writer.join().expect("writer"))
        .collect::<Vec<_>>();

    assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
    assert!(
        results
            .iter()
            .filter_map(|result| result.as_ref().err())
            .all(|error| error.code == ErrorCode::LimitExceeded)
    );
    assert_eq!(
        world.ledger.pending().unwrap().len(),
        holds::MAX_PENDING_HOLDS
    );
}

#[test]
fn r12_hold_is_written_before_launch_and_cleared_after_delete() {
    let world = World::new(0, Some(capable_probe()));
    world.run().expect("run");
    let launched = world.backend.launch_holds.lock().unwrap();
    assert_eq!(launched.len(), 1);
    assert_eq!(launched[0].len(), 1, "the copy had a hold at launch");
    let hold = &launched[0][0];
    assert_eq!(hold.reason, "running");
    assert!(hold.identity.is_some());
    assert_eq!(hold.path, world.backend.seen.lock().unwrap()[0].copy_path);
    assert!(world.ledger.pending().unwrap().is_empty(), "cleared");
    assert!(world.copies_left().is_empty());
}

#[test]
fn r12_crash_after_allocation_is_recovered_from_the_allocated_hold() {
    let world = World::new(0, Some(capable_probe()));
    let parent = world.data.join("tmp");
    let copy = parent.join("copy-crashed-0");
    copy_tree(&world.live, &copy);
    let ports = shared::FakeFilesystem;
    let pinned = ports.checked_path(&parent, false).expect("tmp");
    let boundary = ports
        .acquire(&fs::AcquisitionRequest {
            registered_source: parent.clone(),
            authorized_identity: pinned.identity().expect("tmp identity"),
        })
        .expect("tmp boundary");
    let found = boundary
        .stat(Path::new("copy-crashed-0"))
        .unwrap()
        .expect("copy identity");
    world
        .ledger
        .record(
            &holds::CopyHoldRecord::new(copy.clone(), "allocated", Some("task".into()))
                .with_identity(holds::CopyIdentity::from_entry(&found)),
        )
        .unwrap();
    world.run().expect("the next run recovers it");
    assert!(!copy.exists(), "the orphan copy is deleted");
    assert!(world.ledger.pending().unwrap().is_empty());
}

#[test]
fn r12_unsupported_checked_remove_keeps_the_hold_and_copy() {
    let world = World::new(0, Some(capable_probe()));
    let parent = world.data.join("tmp");
    let copy = parent.join("copy-unsupported-checked-remove");
    copy_tree(&world.live, &copy);
    let ports = shared::FakeFilesystem;
    let pinned = ports.checked_path(&parent, false).expect("tmp");
    let boundary = ports
        .acquire(&fs::AcquisitionRequest {
            registered_source: parent.clone(),
            authorized_identity: pinned.identity().expect("tmp identity"),
        })
        .expect("tmp boundary");
    let found = boundary
        .stat(Path::new("copy-unsupported-checked-remove"))
        .unwrap()
        .expect("copy identity");
    world
        .ledger
        .record(
            &holds::CopyHoldRecord::new(copy.clone(), "allocated", Some("task".into()))
                .with_identity(holds::CopyIdentity::from_entry(&found)),
        )
        .unwrap();
    shared::refuse_checked_removal(&copy);

    world.run().expect("the new run itself passes");

    assert!(copy.join("marker.txt").is_file(), "the held copy stays");
    assert_eq!(
        world.ledger.pending().unwrap(),
        vec![
            holds::CopyHoldRecord::new(copy, "allocated", Some("task".into()))
                .with_identity(holds::CopyIdentity::from_entry(&found))
        ]
    );
}

#[test]
fn r12_a_copy_without_a_recorded_hold_is_never_used() {
    let world = World::build(0, Some(capable_probe()), Shape::LedgerDown);
    let error = world.run().expect_err("no hold, no run");
    assert_eq!(error.code, ErrorCode::IoError);
    assert!(world.backend.seen.lock().unwrap().is_empty());
    assert!(world.copies_left().is_empty(), "the copy is deleted");
}

#[test]
fn r12_each_run_keeps_its_own_log() {
    let world = World::new(0, Some(capable_probe()));
    let first = world.run().expect("first").evidence[0].clone();
    let second = world.run().expect("second").evidence[0].clone();
    assert_ne!(first.log_path, second.log_path, "run-scoped log paths");
    assert_eq!(
        std::fs::read(&first.log_path).unwrap(),
        b"check output line\n"
    );
    assert_eq!(
        std::fs::read(&second.log_path).unwrap(),
        b"check output line\n"
    );
    assert!(!second.infra_error, "the second log was committed");
    assert_eq!(second.log_sha256.len(), 64);
}

#[test]
fn r12_source_hash_comes_from_the_acquisition_identity() {
    let world = World::new(0, Some(capable_probe()));
    let first = world.run().expect("first").evidence[0].clone();
    let hash = first.source_hash.expect("row carries the source hash");
    assert_eq!(hash.len(), 64);
    let task = world
        .state
        .store
        .get("tasks", "task")
        .unwrap()
        .expect("task");
    let Some(JsonValue::Object(summary)) = task.fields.get("runnerEvidence") else {
        panic!("runnerEvidence not stored");
    };
    assert_eq!(summary.get("sourceHash"), Some(&JsonValue::String(hash)));
}

#[test]
fn r12_a_hold_whose_folder_is_gone_is_retired() {
    let world = World::new(0, Some(capable_probe()));
    world
        .ledger
        .record(&holds::CopyHoldRecord::new(
            world.data.join("tmp").join("gone"),
            "cleanup-unconfirmed",
            None,
        ))
        .expect("hold");
    world.run().expect("run");
    assert!(world.ledger.pending().unwrap().is_empty());
}

#[test]
fn r12_reopened_check_gets_a_fresh_cycle_budget() {
    // A required check failing on changed work after a passed cycle
    // opens a new cycle with its first rework admitted, not LimitReached.
    // Task round 3, old base 0, default limit 3: new base 3, cycle 1.
    let world = World::new(3, Some(capable_probe()));
    world
        .state
        .store
        .update("tasks", "task", None, &mut |row| {
            row.fields.insert(
                "reworkRound".into(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(3)),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    world
        .state
        .store
        .insert(
            "review_fix_loops",
            &st::InsertRecord {
                id: "task".into(),
                fields: BTreeMap::from([
                    ("status".into(), JsonValue::String("passed".into())),
                    (
                        "base_round".into(),
                        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(0)),
                    ),
                    ("verdicts".into(), JsonValue::Object(BTreeMap::new())),
                ]),
            },
        )
        .unwrap();
    let result = world.run().expect("public verifier");
    assert_eq!(result.outcome, checks::CheckStepOutcome::Failed);
}

/// A store that counts its writes and ends the process at the armed one,
/// like the assign stop harness: the fault fires before the write, so the
/// store keeps exactly the writes before it.
struct StopStore {
    inner: shared::FakeStore,
    writes: Arc<AtomicUsize>,
    fail_at: Arc<AtomicUsize>,
}

impl StopStore {
    fn note_write(&self) {
        let n = self.writes.fetch_add(1, Ordering::SeqCst) + 1;
        if n == self.fail_at.load(Ordering::SeqCst) {
            panic!("stop at write {n}");
        }
    }
}

impl StorePort for StopStore {
    fn commit_audited(
        &self,
        changes: &[st::AuditedChange],
        obligations: &[st::AuditObligation],
    ) -> Result<st::DurableCommit<()>, WeftonError> {
        self.note_write();
        self.inner.commit_audited(changes, obligations)
    }

    fn get(&self, collection: &str, id: &str) -> Result<Option<st::StoredRecord>, WeftonError> {
        self.inner.get(collection, id)
    }

    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&st::StoredRecord) -> bool,
    ) -> Result<Vec<st::StoredRecord>, WeftonError> {
        self.inner.list(collection, predicate)
    }

    fn insert(
        &self,
        collection: &str,
        record: &st::InsertRecord,
    ) -> Result<st::DurableCommit<st::StoredRecord>, WeftonError> {
        self.note_write();
        self.inner.insert(collection, record)
    }

    fn update(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
        mutator: &mut dyn FnMut(
            &mut st::StoredRecord,
        ) -> Result<Option<st::StoredRecord>, WeftonError>,
    ) -> Result<st::DurableCommit<st::StoredRecord>, WeftonError> {
        self.note_write();
        self.inner.update(collection, id, expected_version, mutator)
    }

    fn update_many(
        &self,
        collection: &str,
        patches: &[st::VersionedPatch],
    ) -> Result<st::DurableCommit<Vec<st::StoredRecord>>, WeftonError> {
        self.note_write();
        self.inner.update_many(collection, patches)
    }

    fn delete(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
    ) -> Result<st::DurableCommit<bool>, WeftonError> {
        self.note_write();
        self.inner.delete(collection, id, expected_version)
    }

    fn prune(
        &self,
        collection: &str,
        predicate: &dyn Fn(&st::StoredRecord) -> bool,
        dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        self.note_write();
        self.inner.prune(collection, predicate, dry_run)
    }

    fn archive_and_prune(
        &self,
        collection: &str,
        archive_collection: &str,
        predicate: &dyn Fn(&st::StoredRecord) -> bool,
        summarize: &mut dyn FnMut(&st::StoredRecord) -> Result<st::InsertRecord, WeftonError>,
    ) -> Result<st::DurableCommit<Vec<String>>, WeftonError> {
        self.note_write();
        self.inner
            .archive_and_prune(collection, archive_collection, predicate, summarize)
    }

    fn acquire_file_lock(
        &self,
        lock_file: &Path,
        options: &st::LockOptions,
    ) -> Result<Box<dyn st::AdvisoryLock>, WeftonError> {
        self.inner.acquire_file_lock(lock_file, options)
    }
}

struct StopState {
    base: Arc<shared::FakeState>,
    fs: CopyFs,
    store: StopStore,
}

impl st::StatePorts for StopState {
    fn store(&self) -> &dyn st::StorePort {
        &self.store
    }

    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        self.base.audit()
    }

    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self.base.credentials()
    }

    fn filesystem(&self) -> &dyn fs::FilesystemPort {
        &self.fs
    }

    fn project_store(&self, _: &str) -> Result<&dyn st::StorePort, WeftonError> {
        panic!("project_store")
    }
}

/// The sandboxed world with a stopping store: the same live tree, backend
/// and seeds as [`World`], so a stop lands in a real verify run.
struct StopWorld {
    _live: shared::FreshDir,
    _data: shared::FreshDir,
    backend: Arc<FakeBackend>,
    verifier: checks::CheckVerifier,
    states: Arc<StopState>,
    ledger: Arc<dyn holds::CopyHoldLedger>,
    closure: Arc<AtomicBool>,
    writes: Arc<AtomicUsize>,
    fail_at: Arc<AtomicUsize>,
}

impl StopWorld {
    fn build(exit: i32) -> StopWorld {
        let live = shared::fresh_dir("r12-live");
        std::fs::write(live.join("marker.txt"), b"live tree").unwrap();
        std::fs::create_dir_all(live.join("src")).unwrap();
        std::fs::write(live.join("src/app.js"), b"console.log(1)").unwrap();
        let data = shared::fresh_dir("r12-data");
        let logs = data.join("logs");
        std::fs::create_dir_all(logs.join("verify")).unwrap();
        let refuse_release = Arc::new(AtomicBool::new(false));
        let ports = |data: &Path| CopyFs {
            data: data.to_path_buf(),
            inner: shared::FakeFilesystem,
            refuse_release: refuse_release.clone(),
        };
        let base = shared::make_state();
        let pinned = ports(&data).checked_path(&logs, false).expect("logs");
        let artifact_root = ports(&data)
            .acquire(&fs::AcquisitionRequest {
                registered_source: logs.clone(),
                authorized_identity: pinned.identity().expect("logs identity"),
            })
            .expect("artifact root");
        let backend = Arc::new(FakeBackend {
            exit,
            flaky: AtomicBool::new(false),
            refuse_first: AtomicUsize::new(0),
            seen: Mutex::new(Vec::new()),
            close_task: None,
            polled: Mutex::new(Vec::new()),
            unconfirmed: AtomicBool::new(false),
            ledger: Mutex::new(None),
            launch_holds: Mutex::new(Vec::new()),
        });
        let writes = Arc::new(AtomicUsize::new(0));
        let fail_at = Arc::new(AtomicUsize::new(0));
        let states: Arc<StopState> = Arc::new(StopState {
            base: base.clone(),
            fs: ports(&data),
            store: StopStore {
                inner: shared::FakeStore::new(),
                writes: writes.clone(),
                fail_at: fail_at.clone(),
            },
        });
        let ports_state: Arc<dyn st::StatePorts> = states.clone();
        let ledger: Arc<dyn holds::CopyHoldLedger> =
            Arc::new(holds::StateCopyHolds::new(ports_state.clone()));
        *backend.ledger.lock().unwrap() = Some(ledger.clone());
        let closure = Arc::new(AtomicBool::new(false));
        let executor = exec::check_executor(
            Arc::new(Idle),
            backend.clone(),
            Arc::new(ports(&data)),
            Some(capable_probe()),
            Arc::from(artifact_root),
            logs,
            Arc::new(shared::FakeClock),
        )
        .with_cancel_source(Arc::new(holds::TaskCancelSource::new(ports_state.clone())))
        .with_hold_ledger(ledger.clone())
        .with_closure_source(Arc::new(FlagClosure(closure.clone())));
        let policy = JsonValue::Object(BTreeMap::from([
            (
                "sandbox_checks".into(),
                JsonValue::Object(BTreeMap::from([(
                    "lint".into(),
                    JsonValue::Object(BTreeMap::from([(
                        "argv".into(),
                        JsonValue::Array(vec![JsonValue::String("sh".into())]),
                    )])),
                )])),
            ),
            (
                "requiredChecks".into(),
                JsonValue::Array(vec![JsonValue::String("lint".into())]),
            ),
            (
                "review".into(),
                JsonValue::Object(BTreeMap::from([(
                    "rerun_failed_once".into(),
                    JsonValue::Bool(false),
                )])),
            ),
        ]));
        let records = [
            (
                "tasks",
                "task",
                BTreeMap::from([
                    ("state".into(), JsonValue::String("REPORTED".into())),
                    ("projectId".into(), JsonValue::String("project".into())),
                    ("assignee".into(), JsonValue::String("agent".into())),
                ]),
            ),
            (
                "projects",
                "project",
                BTreeMap::from([("policy".into(), policy)]),
            ),
            (
                "agents",
                "agent",
                BTreeMap::from([(
                    "worktree".into(),
                    JsonValue::String(live.to_string_lossy().into_owned()),
                )]),
            ),
        ];
        for (collection, id, fields) in records {
            states
                .store
                .inner
                .insert(
                    collection,
                    &st::InsertRecord {
                        id: id.into(),
                        fields,
                    },
                )
                .expect("insert");
        }
        let verifier = checks::check_verifier(ports_state, Arc::new(executor));
        StopWorld {
            _live: live,
            _data: data,
            backend,
            verifier,
            states,
            ledger,
            closure,
            writes,
            fail_at,
        }
    }

    fn run(&self) -> Result<checks::CheckStepResult, WeftonError> {
        checks::verify_checks_step(&self.verifier, "task", None)
    }

    /// Arm the fault for the n-th store write from now; 0 disarms.
    fn arm(&self, n: usize) {
        self.writes.store(0, Ordering::SeqCst);
        self.fail_at.store(n, Ordering::SeqCst);
    }

    /// The stored check row's run id and the stored outcome: the one
    /// record holds both.
    fn stored(&self) -> (String, String, usize) {
        let task = self
            .states
            .store
            .inner
            .get("tasks", "task")
            .expect("get")
            .expect("task");
        let rows = match task.fields.get("checks") {
            Some(JsonValue::Array(rows)) => rows.clone(),
            other => panic!("no stored check rows: {other:?}"),
        };
        let run = match &rows[0] {
            JsonValue::Object(row) => match row.get("runId") {
                Some(JsonValue::String(run)) => run.clone(),
                _ => String::new(),
            },
            _ => String::new(),
        };
        let outcome = match task.fields.get("runnerEvidence") {
            Some(JsonValue::Object(summary)) => match summary.get("outcome") {
                Some(JsonValue::String(outcome)) => outcome.clone(),
                other => panic!("no stored outcome: {other:?}"),
            },
            other => panic!("no stored runner evidence: {other:?}"),
        };
        (run, outcome, rows.len())
    }
}

/// The join of the run identity and the four outcomes: one stored record
/// holds the run id and the judged outcome, and a stop at any store
/// write of the step, retried, keeps both. The record keys the run that
/// produced it (the retry's), never the dead run's, and the check is
/// recorded once.
#[test]
fn r12_stop_between_run_and_record_keeps_run_id_and_outcome() {
    let world = StopWorld::build(1);
    world.arm(usize::MAX);
    let result = world.run().expect("baseline run");
    assert_eq!(result.outcome, checks::CheckStepOutcome::Failed);
    let writes = world.writes.load(Ordering::SeqCst);
    assert!(writes > 0, "the step must write");
    let (base_run, base_outcome, base_rows) = world.stored();
    assert!(!base_run.is_empty(), "the record holds the run id");
    assert_eq!(base_outcome, "failed");
    assert_eq!(base_rows, 1);
    for n in 1..=writes {
        let world = StopWorld::build(1);
        world.arm(n);
        let stopped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| world.run()));
        match stopped {
            Ok(_) => panic!("write {n}: the stop never landed"),
            Err(payload) => {
                let message = payload
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| payload.downcast_ref::<&str>().map(|text| text.to_string()))
                    .unwrap_or_default();
                assert!(
                    message.starts_with("stop at write"),
                    "write {n}: unexpected panic: {message}"
                );
            }
        }
        world.arm(0);
        // The dead run's tree is confirmed closed, so the retry's
        // reconcile retires its hold like the crash tests do.
        world.closure.store(true, Ordering::SeqCst);
        let result = world.run().expect("retry runs");
        assert_eq!(result.outcome, checks::CheckStepOutcome::Failed);
        let (run, outcome, rows) = world.stored();
        assert!(!run.is_empty(), "write {n}: the record holds the run id");
        assert_eq!(outcome, base_outcome, "write {n}: the outcome holds");
        assert_eq!(rows, 1, "write {n}: the check is recorded once");
        let seen = world.backend.seen.lock().unwrap();
        assert!(
            (1..=2).contains(&seen.len()),
            "write {n}: the stopped attempt ran at most once, the retry ran once"
        );
        for pair in seen.windows(2) {
            assert_ne!(
                pair[0].run_id, pair[1].run_id,
                "write {n}: two runs never share one id"
            );
        }
        assert_eq!(
            run,
            seen.last().expect("a run").run_id,
            "write {n}: the record keys the run that produced it"
        );
        // The retry leaves no hold of its own: at most the dead
        // attempt's hold stays, and only because this process still
        // counts its copy as live; a real restart clears the live set
        // and the next reconcile retires it.
        let pending = world.ledger.pending().unwrap();
        assert!(pending.len() <= 1, "write {n}: at most the dead hold stays");
        for hold in &pending {
            assert!(
                !seen.iter().any(|run| run.copy_path == hold.path),
                "write {n}: the retry left its own hold"
            );
        }
    }
}

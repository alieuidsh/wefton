use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use wefton_cli::cli_output::ExitCode;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_review::verify_checks::{
    CheckStepOutcome, CheckVerifier, check_verifier, verify_checks_step,
};
use wefton_review::verify_exec::{CheckExecutor, check_executor};
use wefton_state_ports::store::StatePorts;

type Base = wefton_storage::st_store::StorageStatePorts;

fn io_error(message: impl Into<String>) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: message.into(),
        details: Default::default(),
    }
}

fn invalid(message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: message.into(),
        details: [("reason".into(), JsonValue::String("usage_error".into()))]
            .into_iter()
            .collect(),
    }
}

pub(crate) fn open_base(root: &Path) -> Result<Arc<Base>, WeftonError> {
    use wefton_state_ports::filesystem::LocalFolderGuard;
    wefton_host_state::core_synced_folders::SyncedFolderGuard.assert_local_folder(root)?;
    let filesystem = wefton_host_state::fs_boundary::host_filesystem_adapter(root)?;
    let credentials = wefton_host_state::signin_store::host_credential_store(root, vec![])?;
    let pin = wefton_storage::st_must_exist::pin_data_dir(root)?;
    let store = wefton_storage::st_store::open_pinned_file_store(
        &pin,
        wefton_storage::st_store::FileStoreOptions {
            dir: root.to_path_buf(),
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 8 * 1024 * 1024,
        },
    );
    let audit = wefton_storage::st_audit_log::open_audit_log(
        wefton_storage::st_audit_log::AuditLogOptions {
            file: root.join(wefton_foundation::AUDIT_LOG_FILE),
            lock_timeout: Duration::from_secs(10),
            max_segment_bytes: wefton_storage::AUDIT_SEGMENT_BYTES_DEFAULT,
        },
    );
    Ok(Arc::new(wefton_storage::st_store::storage_state_ports(
        store,
        audit,
        Box::new(filesystem),
        Box::new(credentials),
    )))
}

pub(crate) fn ensure_dirs(
    filesystem: &dyn wefton_state_ports::filesystem::FilesystemPort,
    root: &Path,
    dirs: &[std::path::PathBuf],
) -> Result<(), WeftonError> {
    use wefton_state_ports::filesystem::AcquisitionRequest;
    let identity = filesystem
        .checked_path(root, false)?
        .identity()
        .ok_or_else(|| io_error("data directory identity unavailable"))?;
    let boundary = filesystem.acquire(&AcquisitionRequest {
        registered_source: root.to_path_buf(),
        authorized_identity: identity,
    })?;
    for dir in dirs {
        let mut current = std::path::PathBuf::new();
        for part in dir.components() {
            current.push(part);
            retry_race(|| {
                if boundary.stat(&current)?.is_none()
                    && let Err(error) = boundary.create_private_directory(&current)
                    // Two checks composed at once: the other one made it.
                    && boundary.stat(&current)?.is_none()
                {
                    return Err(error);
                }
                Ok(())
            })?;
        }
    }
    Ok(())
}

/// Retry a racy directory step like bootstrap creation does; fail closed.
fn retry_race(mut attempt: impl FnMut() -> Result<(), WeftonError>) -> Result<(), WeftonError> {
    for _ in 0..10 {
        match attempt() {
            Err(error) if is_compose_race(&error) => continue,
            done => return done,
        }
    }
    attempt()
}

fn is_compose_race(error: &WeftonError) -> bool {
    error.code == ErrorCode::Conflict
        || error.code == ErrorCode::Forbidden
            && matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "EUNSAFE")
}

pub(crate) fn ensure_project_dirs(
    filesystem: &dyn wefton_state_ports::filesystem::FilesystemPort,
    root: &Path,
    project: &str,
) -> Result<(), WeftonError> {
    let dirs = [
        Path::new("projects").join(project).join("locks"),
        Path::new("locks").to_path_buf(),
    ];
    ensure_dirs(filesystem, root, &dirs)
}

pub(crate) fn route(
    base: Arc<Base>,
    root: &Path,
    task_id: &str,
) -> Result<Arc<ProjectState>, WeftonError> {
    let mut project = None;
    for record in base.store().list("projects", &|_| true)? {
        ensure_project_dirs(base.filesystem(), root, &record.id)?;
        if base
            .project_store(&record.id)?
            .get("tasks", task_id)?
            .is_some()
        {
            if project.is_some() {
                return Err(invalid("task id is ambiguous"));
            }
            project = Some(record.id);
        }
    }
    let project = project.ok_or_else(|| WeftonError {
        code: ErrorCode::NotFound,
        message: "task not found".into(),
        details: Default::default(),
    })?;
    base.project_store(&project)?;
    Ok(Arc::new(ProjectState {
        inner: base,
        project,
    }))
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn prepare_backend(
    root: &Path,
    filesystem: &dyn wefton_state_ports::filesystem::FilesystemPort,
    backend: wefton_isolation_backends::linux_bubblewrap::BubblewrapBackend,
    state: Arc<dyn StatePorts>,
    batch: Option<(&str, &str)>,
) -> Result<
    (
        wefton_isolation_backends::linux_bubblewrap::BubblewrapBackend,
        Option<wefton_contracts::platform_records::BackendProbeResult>,
    ),
    WeftonError,
> {
    use super::{n01_check_image::ShellImage, n01_check_owner::CheckOwner};
    use wefton_contracts::platform_records as pr;
    use wefton_isolation_backends::linux_bubblewrap::{CheckImagePort, CheckLimits};
    let config_root = super::n01_project::pin_directory(filesystem, root)?;
    let uninitialized = config_root.stat(Path::new("sandbox.json"))?.is_none()
        && config_root.stat(Path::new("sandbox"))?.is_none();
    config_root.close()?;
    if uninitialized {
        return Ok((backend, None));
    }
    let config = super::n01_project::initialized_sandbox(filesystem)?;
    let JsonValue::Object(config) = config else {
        unreachable!()
    };
    let Some(JsonValue::Object(sandbox)) = config.get("sandbox") else {
        return Ok((backend, None));
    };
    let (Some(JsonValue::String(runtime)), Some(JsonValue::String(executable))) =
        (sandbox.get("runtime"), sandbox.get("executable"))
    else {
        return Ok((backend, None));
    };
    if runtime != "bubblewrap" {
        return Ok((backend, None));
    }

    let tmp = root.join("tmp");
    let boundary = super::n01_project::pin_directory(filesystem, &tmp)?;
    let image = Arc::new(ShellImage::create(&tmp, boundary.as_ref())?);
    let (digest, image_path) = image.resolve()?;
    let scope = wefton_host_state::platform_scope::platform_scope(root)?;
    let probe_argv = super::n01_check_profile::check_image_probe_argv(
        image_path
            .to_str()
            .ok_or_else(|| invalid("check image path is not UTF-8"))?,
    );
    // The probe is a sandbox start like any other: no filter, no probe.
    let filter = wefton_process::sealed_filter::SealedFilter::create()
        .map_err(|_| invalid("sandbox filter is unavailable"))?;
    let mut sealed = vec!["--seccomp".to_owned(), filter.fd_number()];
    sealed.extend(probe_argv);
    wefton_process::runtime_probe::verify_backend_command_sealed(
        executable,
        &sealed,
        Duration::from_secs(10),
        |command| filter.arm(command),
    )?;
    let probe = pr::BackendProbeResult {
        interface_revision: pr::interface_revision(),
        schema_version: pr::schema_version(),
        request_id: "n01-checks-probe".into(),
        scope,
        reason_code: "n01.checks".into(),
        status: pr::BackendProbeStatus::Supported,
        backend_id: "linux-bubblewrap".into(),
        observed_integration: None,
        os_version: None,
        interactive_session: pr::InteractiveSessionStatus::Unconfirmed,
        capabilities: vec![pr::EnforcementCapabilityEvidence {
            name: "check_namespaces_and_shell".into(),
            level: pr::EnforcementCapabilityLevel::Native,
            evidence_ref: digest.clone(),
            preserved_gpu_semantics: vec![],
        }],
        observed_at: std::time::SystemTime::now(),
        fix_keys: vec![],
    };
    let mut owner = CheckOwner::new(root, digest, state)?;
    if let Some((project, leader)) = batch {
        owner = owner.for_batch(project, leader);
    }
    let owner = Arc::new(owner);
    let backend =
        backend.with_check_launch(executable.into(), image, CheckLimits::default(), owner)?;
    Ok((backend, Some(probe)))
}

pub(crate) fn compose_executor(
    root: &Path,
    state: Arc<dyn StatePorts>,
) -> Result<CheckExecutor, WeftonError> {
    compose_executor_with_owner(root, state, None)
}

pub(crate) fn compose_batch_executor(
    root: &Path,
    state: Arc<dyn StatePorts>,
    project: &str,
    leader: &str,
) -> Result<CheckExecutor, WeftonError> {
    let state = crate::close_sequence::project_state(state, project.to_owned());
    let executor = compose_executor_with_owner(root, state.clone(), Some((project, leader)))?;
    Ok(bind_recovery(executor, state))
}

fn compose_executor_with_owner(
    root: &Path,
    state: Arc<dyn StatePorts>,
    batch: Option<(&str, &str)>,
) -> Result<CheckExecutor, WeftonError> {
    use wefton_state_ports::filesystem::{AcquisitionRequest, FilesystemPort};
    let process: Arc<dyn wefton_execution_ports::process::ProcessPort> = Arc::new(
        wefton_process::tree_supervision::native_tree_supervisor(false),
    );
    let backend =
        wefton_isolation_backends::linux_bubblewrap::BubblewrapBackend::new(process.clone());
    let filesystem = wefton_host_state::fs_boundary::host_filesystem_adapter(root)?;
    let logs = root.join("logs");
    ensure_dirs(
        &filesystem,
        root,
        &[
            Path::new("logs").join("verify"),
            Path::new("tmp").to_path_buf(),
        ],
    )?;
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    let (backend, probe) = prepare_backend(root, &filesystem, backend, state.clone(), batch)?;
    #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
    let probe = {
        let _ = (state, batch);
        None
    };
    // Checks are launches like turns: the wrapper resolves each run's
    // limits from its own project and space, and keeps its books.
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    let backend: Arc<dyn wefton_execution_ports::isolation_backend::IsolationBackend> =
        Arc::new(super::n01_check_books::CheckBooksBackend::new(
            Arc::new(backend),
            state.clone(),
            batch.is_some(),
            root.to_path_buf(),
        ));
    #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
    let backend: Arc<dyn wefton_execution_ports::isolation_backend::IsolationBackend> =
        Arc::new(backend);
    let identity = filesystem
        .checked_path(&logs, false)?
        .identity()
        .ok_or_else(|| io_error("log directory identity unavailable"))?;
    let artifact_root = filesystem.acquire(&AcquisitionRequest {
        registered_source: logs.clone(),
        authorized_identity: identity,
    })?;
    let executor = check_executor(
        process,
        backend,
        Arc::new(filesystem),
        probe,
        Arc::from(artifact_root),
        logs,
        Arc::new(wefton_process::clock::NativeClock),
    );
    Ok(executor)
}

/// A copy's processes are known to be gone when no launch row names it
/// anymore: every release deletes its row, so a row left means a run
/// still owns the copy. A running hold never confirms, whatever the rows
/// say: between the hold and the launch row lies a window where no row
/// exists yet for a live run.
struct LaunchClosure(Arc<dyn StatePorts>);

impl wefton_review::verify_copy_holds::CheckClosureSource for LaunchClosure {
    fn closure_confirmed(
        &self,
        hold: &wefton_review::verify_copy_holds::CopyHoldRecord,
    ) -> Result<bool, WeftonError> {
        use wefton_review::verify_copy_holds::REASON_RUNNING;
        if hold.reason == REASON_RUNNING {
            return Ok(false);
        }
        let path = JsonValue::String(hold.path.to_string_lossy().into_owned());
        let launches = self.0.store().list("verification-check-launches", &|row| {
            row.fields.get("copyPath") == Some(&path)
        })?;
        Ok(launches.is_empty())
    }
}

pub(crate) fn bind_recovery(executor: CheckExecutor, state: Arc<dyn StatePorts>) -> CheckExecutor {
    use wefton_review::verify_copy_holds::{StateCopyHolds, TaskCancelSource};
    executor
        .with_closure_source(Arc::new(LaunchClosure(state.clone())))
        .with_cancel_source(Arc::new(TaskCancelSource::new(state.clone())))
        .with_hold_ledger(Arc::new(StateCopyHolds::new(state)))
}

fn outcome_text(outcome: &CheckStepOutcome) -> &'static str {
    match outcome {
        CheckStepOutcome::Stale => "stale",
        CheckStepOutcome::NoChecks => "no_checks",
        CheckStepOutcome::Failed => "failed",
        CheckStepOutcome::Skipped => "skipped",
        CheckStepOutcome::NotRunHere => "not_run_here",
        CheckStepOutcome::Unavailable => "unavailable",
        CheckStepOutcome::Passed => "passed",
        CheckStepOutcome::LimitReached => "limit_reached",
        CheckStepOutcome::Unfinished => "unfinished",
    }
}

pub(crate) fn run_step(
    verifier: &CheckVerifier,
    state: &dyn StatePorts,
    task_id: &str,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    let result = verify_checks_step(verifier, task_id, None)?;
    let stored = state.store().get("tasks", task_id)?;
    let stored_field = |name: &str| {
        stored
            .as_ref()
            .and_then(|row| row.fields.get(name).cloned())
    };
    let printed = JsonValue::Object(
        [
            ("taskId".to_string(), JsonValue::String(task_id.into())),
            (
                "outcome".to_string(),
                JsonValue::String(outcome_text(&result.outcome).into()),
            ),
            (
                "checks".to_string(),
                stored_field("checks").unwrap_or(JsonValue::Array(Vec::new())),
            ),
            (
                "runnerEvidence".to_string(),
                stored_field("runnerEvidence").unwrap_or(JsonValue::Null),
            ),
        ]
        .into_iter()
        .collect(),
    );
    writeln!(
        out,
        "{}",
        wefton_storage::st_audit_log::canonical_json(&printed)
    )
    .map_err(|e| io_error(e.to_string()))?;
    Ok(ExitCode::Success)
}

pub(crate) fn after_report(
    root: &Path,
    task: &st::StoredRecord,
    report_revision: u64,
    state: Arc<dyn StatePorts>,
) -> Result<(), WeftonError> {
    let project = match task.fields.get("projectId") {
        Some(JsonValue::String(project)) => project,
        _ => return Err(invalid("reported task has no project")),
    };
    let project = state
        .store()
        .get("projects", project)?
        .ok_or_else(|| invalid("reported task project is missing"))?;
    let empty = JsonValue::Null;
    let policy = project.fields.get("policy").unwrap_or(&empty);
    if !wefton_review::verify_checks::has_runner_checks(policy, task) {
        return Ok(());
    }
    let executor = bind_recovery(compose_executor(root, state.clone())?, state.clone());
    let verifier = check_verifier(state, Arc::new(executor))
        .with_git(Arc::new(wefton_process::worktree_git::GitRunAdapter));
    let outcome = verify_checks_step(&verifier, &task.id, Some(report_revision))?;
    let (code, message, reason) = match outcome.outcome {
        CheckStepOutcome::Stale => (
            ErrorCode::Conflict,
            "task report changed before checks ran",
            "runner_report_changed",
        ),
        CheckStepOutcome::NoChecks => (
            ErrorCode::Conflict,
            "configured checks could not run for this report",
            "runner_checks_unavailable",
        ),
        _ => return Ok(()),
    };
    Err(WeftonError {
        code,
        message: message.into(),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    })
}

pub(crate) fn dispatch(
    task_id: &str,
    data_dir: &Path,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    if task_id.trim().is_empty() {
        return Err(invalid("task checks requires a task id"));
    }
    if data_dir.as_os_str().is_empty() {
        return Err(invalid("task checks requires --data-dir"));
    }
    let state = route(open_base(data_dir)?, data_dir, task_id)?;
    let executor = bind_recovery(compose_executor(data_dir, state.clone())?, state.clone());
    let verifier = check_verifier(state.clone(), Arc::new(executor))
        .with_git(Arc::new(wefton_process::worktree_git::GitRunAdapter));
    run_step(&verifier, state.as_ref(), task_id, out)
}

pub(crate) struct ProjectState {
    inner: Arc<Base>,
    project: String,
}
impl StatePorts for ProjectState {
    fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
        self
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        self.inner.audit()
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        self.inner.filesystem()
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self.inner.credentials()
    }
    fn project_store(
        &self,
        id: &str,
    ) -> Result<&dyn wefton_state_ports::store::StorePort, WeftonError> {
        self.inner.project_store(id)
    }
}

impl ProjectState {
    fn select(
        &self,
        collection: &str,
    ) -> Result<&dyn wefton_state_ports::store::StorePort, WeftonError> {
        if collection == "projects" {
            Ok(self.inner.store())
        } else {
            self.inner.project_store(&self.project)
        }
    }
}

use wefton_state_ports::store as st;
impl st::StorePort for ProjectState {
    fn data_root(&self) -> Option<&std::path::Path> {
        self.inner.store().data_root()
    }

    fn get(&self, c: &str, id: &str) -> Result<Option<st::StoredRecord>, WeftonError> {
        self.select(c)?.get(c, id)
    }
    fn list(
        &self,
        c: &str,
        p: &dyn Fn(&st::StoredRecord) -> bool,
    ) -> Result<Vec<st::StoredRecord>, WeftonError> {
        self.select(c)?.list(c, p)
    }
    fn insert(
        &self,
        c: &str,
        r: &st::InsertRecord,
    ) -> Result<st::DurableCommit<st::StoredRecord>, WeftonError> {
        self.select(c)?.insert(c, r)
    }
    fn update(
        &self,
        c: &str,
        id: &str,
        v: Option<u64>,
        f: &mut dyn FnMut(&mut st::StoredRecord) -> Result<Option<st::StoredRecord>, WeftonError>,
    ) -> Result<st::DurableCommit<st::StoredRecord>, WeftonError> {
        self.select(c)?.update(c, id, v, f)
    }
    fn update_many(
        &self,
        c: &str,
        p: &[st::VersionedPatch],
    ) -> Result<st::DurableCommit<Vec<st::StoredRecord>>, WeftonError> {
        self.select(c)?.update_many(c, p)
    }
    fn delete(
        &self,
        c: &str,
        id: &str,
        v: Option<u64>,
    ) -> Result<st::DurableCommit<bool>, WeftonError> {
        self.select(c)?.delete(c, id, v)
    }
    fn prune(
        &self,
        c: &str,
        p: &dyn Fn(&st::StoredRecord) -> bool,
        dry: bool,
    ) -> Result<Vec<String>, WeftonError> {
        self.select(c)?.prune(c, p, dry)
    }
    fn archive_and_prune(
        &self,
        c: &str,
        a: &str,
        p: &dyn Fn(&st::StoredRecord) -> bool,
        f: &mut dyn FnMut(&st::StoredRecord) -> Result<st::InsertRecord, WeftonError>,
    ) -> Result<st::DurableCommit<Vec<String>>, WeftonError> {
        self.select(c)?.archive_and_prune(c, a, p, f)
    }
    fn commit_audited(
        &self,
        c: &[st::AuditedChange],
        o: &[st::AuditObligation],
    ) -> Result<st::DurableCommit<()>, WeftonError> {
        self.select("tasks")?.commit_audited(c, o)
    }
    fn commit_audited_at_head(
        &self,
        c: &[st::AuditedChange],
        o: &[st::AuditObligation],
    ) -> Result<st::DurableCommit<()>, WeftonError> {
        self.select("tasks")?.commit_audited_at_head(c, o)
    }
    fn acquire_file_lock(
        &self,
        p: &Path,
        o: &st::LockOptions,
    ) -> Result<Box<dyn st::AdvisoryLock>, WeftonError> {
        self.select("tasks")?.acquire_file_lock(p, o)
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::sync::Mutex;

    const PROJECT: &str = "proj_00000000000000000000000000000001";
    const TASK: &str = "task_00000000000000000000000000000001";
    const AGENT: &str = "agent_00000000000000000000000000000001";
    use wefton_contracts::{platform_records as pr, platform_tree_records as tr};
    use wefton_execution_ports::{isolation_backend as ib, process as proc};

    #[test]
    fn diskfull_missing_project_returns_an_error_on_both_routes() {
        let dir = tempfile::tempdir().unwrap();
        let inner = open_base(dir.path()).unwrap();
        let close = crate::close_sequence::project_state(inner.clone(), PROJECT.into());
        let checks = ProjectState {
            inner,
            project: PROJECT.into(),
        };
        for route in [close.store(), checks.store()] {
            let error = route.get("tasks", TASK).unwrap_err();
            assert_eq!(error.code, ErrorCode::NotFound);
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

    struct Backend {
        copies: Mutex<Vec<std::path::PathBuf>>,
    }

    fn scope() -> pr::PlatformScope {
        pr::PlatformScope {
            os: "fixture".into(),
            user_identity: "owner".into(),
            data_dir_identity: "data".into(),
            project_id: None,
        }
    }

    fn finished(kind: ib::CheckSandboxKind) -> ib::CheckExecutionResult {
        let tree = tr::ProcessTreeIdentity {
            interface_revision: "1".into(),
            schema_version: 1,
            request_id: "check".into(),
            scope: scope(),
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
        let closure = tr::TreeCloseResult {
            interface_revision: "1".into(),
            schema_version: 1,
            request_id: "check".into(),
            scope: scope(),
            reason_code: String::new(),
            status: tr::TreeCloseStatus::VerifiedDead,
            tree_id: "tree".into(),
            verified_scopes: vec!["tree".into()],
            unconfirmed_scopes: vec![],
            exit_code: Some(0),
            signal: None,
            pending_operation_id: None,
        };
        ib::CheckExecutionResult {
            facts: None,
            applied: None,
            kind,
            started_at: Some(std::time::UNIX_EPOCH),
            tree: Some(tree),
            closure: Some(closure),
            exit: Some(proc::ChildExit {
                exit_code: Some(0),
                signal: None,
            }),
            timed_out: false,
            cancelled: false,
            error: None,
        }
    }

    #[rustfmt::skip]
    impl ib::IsolationBackend for Backend {
        fn engine_command(&self, _: &[String], _: Duration) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> { panic!("engine") }
        fn probe(&self, _: &pr::BackendProbeRequest) -> Result<pr::BackendProbeResult, WeftonError> { panic!("probe") }
        fn spawn(&self, _: &pr::BackendSpawnRequest) -> pr::BackendLaunchResult { panic!("backend spawn") }
        fn network_apply(&self, _: &pr::NetworkApplyRequest) -> Result<ib::NetworkApplyResult, WeftonError> { panic!("network") }
        fn exec_bounded(&self, _: &pr::BoundedExecRequest) -> Result<ib::BoundedExecResult, WeftonError> { panic!("exec") }
        fn run_check(&self, request: &ib::CheckExecutionRequest, _: &dyn wefton_execution_ports::clock::ClockPort, _: &dyn Fn() -> Result<bool, WeftonError>, on_output: &mut ib::CheckOutputCallback<'_>) -> Result<ib::CheckExecutionResult, WeftonError> {
            self.copies.lock().unwrap().push(request.copy_path.clone());
            std::fs::write(request.copy_path.join("scratch.txt"), b"inside the copy").unwrap();
            on_output(false, b"lint ok\n")?;
            Ok(finished(request.kind.clone()))
        }
    }

    fn capable() -> pr::BackendProbeResult {
        pr::BackendProbeResult {
            interface_revision: "1".into(),
            schema_version: 1,
            request_id: "probe".into(),
            scope: scope(),
            reason_code: String::new(),
            status: pr::BackendProbeStatus::Supported,
            backend_id: "fixture".into(),
            observed_integration: None,
            os_version: None,
            interactive_session: pr::InteractiveSessionStatus::Present,
            capabilities: vec![pr::EnforcementCapabilityEvidence {
                name: "namespaces".into(),
                level: pr::EnforcementCapabilityLevel::Native,
                evidence_ref: "proof".into(),
                preserved_gpu_semantics: vec![],
            }],
            observed_at: std::time::UNIX_EPOCH,
            fix_keys: vec![],
        }
    }

    fn text(value: &str) -> JsonValue {
        JsonValue::String(value.into())
    }

    fn object(rows: Vec<(&str, JsonValue)>) -> JsonValue {
        JsonValue::Object(rows.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
    }

    fn insert(store: &dyn st::StorePort, collection: &str, id: &str, rows: Vec<(&str, JsonValue)>) {
        let JsonValue::Object(fields) = object(rows) else {
            unreachable!()
        };
        let record = st::InsertRecord {
            id: id.into(),
            fields,
        };
        store.insert(collection, &record).expect("insert");
    }

    fn seed(data: &Path, live: &Path) {
        let base = open_base(data).expect("open");
        ensure_project_dirs(base.filesystem(), data, PROJECT).expect("dirs");
        let lint = object(vec![("argv", JsonValue::Array(vec![text("sh")]))]);
        let policy = object(vec![
            ("sandbox_checks", object(vec![("lint", lint)])),
            ("requiredChecks", JsonValue::Array(vec![text("lint")])),
        ]);
        insert(base.store(), "projects", PROJECT, vec![("policy", policy)]);
        let project = base.project_store(PROJECT).expect("project store");
        let task = vec![
            ("state", text("REPORTED")),
            ("projectId", text(PROJECT)),
            ("assignee", text(AGENT)),
            ("summary", text("done")),
        ];
        insert(project, "tasks", TASK, task);
        let agent = vec![("worktree", text(&live.to_string_lossy()))];
        insert(project, "agents", AGENT, agent);
    }

    fn dirs() -> (tempfile::TempDir, tempfile::TempDir) {
        (
            tempfile::tempdir().expect("live"),
            tempfile::tempdir().expect("data"),
        )
    }

    #[test]
    fn r12_handler_prints_check_results() {
        use wefton_state_ports::filesystem::{AcquisitionRequest, FilesystemPort as _};
        let (live_dir, data_dir) = dirs();
        let live = live_dir.path().canonicalize().unwrap();
        let data = data_dir.path().canonicalize().unwrap();
        std::fs::write(live.join("marker.txt"), b"live tree").unwrap();
        seed(&data, &live);
        let state = route(open_base(&data).unwrap(), &data, TASK).expect("route");
        compose_executor(&data, state.clone()).expect("compose");
        let backend = Arc::new(Backend {
            copies: Mutex::new(Vec::new()),
        });
        let filesystem =
            Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(&data).unwrap());
        let logs = data.join("logs");
        let identity = filesystem
            .checked_path(&logs, false)
            .unwrap()
            .identity()
            .unwrap();
        let artifact_root = filesystem
            .acquire(&AcquisitionRequest {
                registered_source: logs.clone(),
                authorized_identity: identity,
            })
            .unwrap();
        let executor = check_executor(
            Arc::new(Idle),
            backend.clone(),
            filesystem,
            Some(capable()),
            Arc::from(artifact_root),
            logs,
            Arc::new(wefton_process::clock::NativeClock),
        );
        let executor = bind_recovery(executor, state.clone());
        let verifier = check_verifier(state.clone(), Arc::new(executor));
        let mut out = Vec::new();
        let code = run_step(&verifier, state.as_ref(), TASK, &mut out).expect("step");
        assert!(matches!(code, ExitCode::Success));
        let printed: serde_json::Value = serde_json::from_slice(&out).expect("json");
        assert_eq!(printed["taskId"], TASK);
        assert_eq!(printed["outcome"], "passed");
        let row = &printed["checks"][0];
        assert_eq!(row["name"], "lint");
        assert_eq!(row["exitCode"], 0);
        assert_eq!(row["isolation"], "native");
        assert_eq!(row["logSha256"].as_str().map(str::len), Some(64));
        assert_eq!(row["sourceHash"].as_str().map(str::len), Some(64));
        assert_eq!(printed["runnerEvidence"]["outcome"], "passed");
        let copies = backend.copies.lock().unwrap();
        assert_eq!(copies.len(), 1);
        assert_ne!(copies[0], live, "ran on a copy, not the live tree");
        assert!(!copies[0].exists(), "the copy is removed afterwards");
        assert!(!live.join("scratch.txt").exists(), "live tree untouched");
        assert!(live.join("marker.txt").is_file());
    }

    #[test]
    fn r12_handler_refuses_without_a_bound_check_backend() {
        let (live_dir, data_dir) = dirs();
        let live = live_dir.path().canonicalize().unwrap();
        let data = data_dir.path().canonicalize().unwrap();
        seed(&data, &live);
        let mut out = Vec::new();
        let error = dispatch(TASK, &data, &mut out).expect_err("refused");
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert_eq!(
            error.details.get("reason"),
            Some(&text("sandbox_unavailable"))
        );
        assert!(out.is_empty(), "nothing is printed for a refusal");
        assert!(!live.join("scratch.txt").exists());
    }
    struct Refusing(Box<dyn wefton_state_ports::filesystem::FilesystemPort>);
    #[rustfmt::skip]
    impl wefton_state_ports::filesystem::FilesystemPort for Refusing {
        fn entry_stat(&self, p: &Path) -> Result<wefton_state_ports::filesystem::EntryStat, WeftonError> { self.0.entry_stat(p) }
        fn real_path(&self, p: &Path) -> Result<std::path::PathBuf, WeftonError> { self.0.real_path(p) }
        fn readable_dir(&self, p: &Path) -> Result<bool, WeftonError> { self.0.readable_dir(p) }
        fn checked_path(&self, p: &Path, missing: bool) -> Result<Box<dyn wefton_state_ports::filesystem::PinnedEntry>, WeftonError> { self.0.checked_path(p, missing) }
        fn acquire(&self, _: &wefton_state_ports::filesystem::AcquisitionRequest) -> Result<Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>, WeftonError> { Err(io_error("acquire refused")) }
        fn allocate_disposable_copy(&self, s: &wefton_state_ports::filesystem::AcquisitionRequest, c: &Path, p: &Path) -> Result<wefton_state_ports::filesystem::DisposableCopy, WeftonError> { self.0.allocate_disposable_copy(s, c, p) }
    }

    #[test]
    fn r12_directories_are_made_through_the_filesystem_port() {
        let (_live, data_dir) = dirs();
        let data = data_dir.path().canonicalize().unwrap();
        let adapter = || wefton_host_state::fs_boundary::host_filesystem_adapter(&data).unwrap();
        let refusing = Refusing(Box::new(adapter()));
        ensure_project_dirs(&refusing, &data, PROJECT).expect_err("the port refused");
        assert!(
            !data.join("locks").exists(),
            "no directory made around the port"
        );
        assert!(!data.join("projects").exists());
        ensure_project_dirs(&adapter(), &data, PROJECT).expect("through the port");
        assert!(data.join("locks").is_dir());
        assert!(data.join("projects").join(PROJECT).join("locks").is_dir());
        ensure_project_dirs(&adapter(), &data, PROJECT).expect("idempotent");
        ensure_dirs(
            &adapter(),
            &data,
            &[
                Path::new("logs").join("verify"),
                Path::new("tmp").to_path_buf(),
            ],
        )
        .expect("verify and tmp dirs");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for dir in [
                data.join("locks"),
                data.join("projects").join(PROJECT).join("locks"),
                data.join("logs").join("verify"),
                data.join("tmp"),
            ] {
                assert_eq!(
                    std::fs::metadata(&dir).unwrap().permissions().mode() & 0o7777,
                    0o700,
                    "check dirs must be owner-only: {}",
                    dir.display()
                );
            }
        }
    }

    #[test]
    fn r12_project_open_refuses_executables_the_check_image_lacks() {
        use crate::app_entry::check_detect::check_tool_available;
        use crate::app_entry::n01_project::add_required_checks;
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("checks.json");
        // `cargo` follows the one rule: accepted with a toolchain, refused
        // with its name and remedy without one.
        std::fs::write(&path, br#"{"lint": {"argv": ["cargo", "test"]}}"#).unwrap();
        let mut policy = object(Vec::new());
        if check_tool_available("cargo") {
            add_required_checks(&mut policy, &path).expect("cargo is allowed with a toolchain");
        } else {
            let error = add_required_checks(&mut policy, &path)
                .expect_err("cargo is not provided without a toolchain");
            assert!(
                error.message.contains("`cargo`")
                    && error.message.contains("rustup toolchain install stable"),
                "cargo refusal names the tool and the remedy: {}",
                error.message
            );
        }
        // A tool no check may name is refused as unsupported, by name, with
        // a supported command instead of an install that helps nothing.
        std::fs::write(&path, br#"{"lint": {"argv": ["wefton-no-such-tool"]}}"#).unwrap();
        let mut policy = object(Vec::new());
        let error = add_required_checks(&mut policy, &path).expect_err("unknown tool is refused");
        assert!(
            error.message.contains("`wefton-no-such-tool`")
                && error.message.contains("not supported")
                && error.message.contains("sh, cargo"),
            "refusal names the unsupported tool: {}",
            error.message
        );
        std::fs::write(&path, br#"{"lint": {"argv": ["sh", "scripts/test.sh"]}}"#).unwrap();
        let mut policy = object(Vec::new());
        add_required_checks(&mut policy, &path).expect("sh is allowed");
        let JsonValue::Object(policy) = &policy else {
            panic!("policy stays an object");
        };
        assert_eq!(
            policy.get("required_checks"),
            Some(&JsonValue::Array(vec![text("lint")]))
        );
    }

    #[test]
    fn r12_hold_ledger_survives_in_the_real_project_store() {
        use wefton_review::verify_copy_holds::{CopyHoldLedger, CopyHoldRecord, StateCopyHolds};
        let (live_dir, data_dir) = dirs();
        let live = live_dir.path().canonicalize().unwrap();
        let data = data_dir.path().canonicalize().unwrap();
        seed(&data, &live);
        let state = route(open_base(&data).unwrap(), &data, TASK).expect("route");
        let ledger = StateCopyHolds::new(state);
        let hold = CopyHoldRecord::new(
            data.join("tmp").join("copy-a"),
            "release-failed",
            Some(TASK.into()),
        );
        ledger.record(&hold).expect("record");
        ledger.record(&hold).expect("recording twice keeps one");
        let again = route(open_base(&data).unwrap(), &data, TASK).expect("route again");
        let pending = StateCopyHolds::new(again).pending().expect("pending");
        assert_eq!(pending, vec![hold.clone()]);
        ledger.clear(&hold.id).expect("clear");
        ledger.clear(&hold.id).expect("clearing twice is fine");
        assert!(ledger.pending().unwrap().is_empty());
    }

    #[test]
    fn open_base_never_recreates_a_removed_root() {
        let dir = tempfile::tempdir().expect("tmp");
        let root = dir.path().join("data");
        std::fs::create_dir(&root).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        assert!(open_base(&root).is_err());
        assert!(
            !root.exists(),
            "turn-end check state must not recreate a removed root"
        );
    }

    #[test]
    fn compose_race_retries_eunsafe_then_fails_closed() {
        fn eunsafe() -> WeftonError {
            let mut error = io_error("raced");
            error.code = ErrorCode::Forbidden;
            error
                .details
                .insert("reason".into(), JsonValue::String("EUNSAFE".into()));
            error
        }
        let mut calls = 0;
        let done = retry_race(|| {
            calls += 1;
            if calls < 3 { Err(eunsafe()) } else { Ok(()) }
        });
        assert!(done.is_ok() && calls == 3, "{calls}");
        let mut calls = 0;
        let done = retry_race(|| {
            calls += 1;
            Err(eunsafe())
        });
        assert!(done.is_err() && calls == 11, "{calls}");
        let done = retry_race(|| Err(io_error("boom")));
        assert!(done.is_err());
    }

    struct ClosureStore {
        rows: Vec<st::StoredRecord>,
    }
    impl st::StorePort for ClosureStore {
        fn get(&self, _: &str, _: &str) -> Result<Option<st::StoredRecord>, WeftonError> {
            unreachable!()
        }
        fn list(
            &self,
            _: &str,
            predicate: &dyn Fn(&st::StoredRecord) -> bool,
        ) -> Result<Vec<st::StoredRecord>, WeftonError> {
            Ok(self
                .rows
                .iter()
                .filter(|row| predicate(row))
                .cloned()
                .collect())
        }
        fn insert(
            &self,
            _: &str,
            _: &st::InsertRecord,
        ) -> Result<st::DurableCommit<st::StoredRecord>, WeftonError> {
            unreachable!()
        }
        fn update(
            &self,
            _: &str,
            _: &str,
            _: Option<u64>,
            _: &mut dyn FnMut(
                &mut st::StoredRecord,
            ) -> Result<Option<st::StoredRecord>, WeftonError>,
        ) -> Result<st::DurableCommit<st::StoredRecord>, WeftonError> {
            unreachable!()
        }
        fn update_many(
            &self,
            _: &str,
            _: &[st::VersionedPatch],
        ) -> Result<st::DurableCommit<Vec<st::StoredRecord>>, WeftonError> {
            unreachable!()
        }
        fn delete(
            &self,
            _: &str,
            _: &str,
            _: Option<u64>,
        ) -> Result<st::DurableCommit<bool>, WeftonError> {
            unreachable!()
        }
        fn prune(
            &self,
            _: &str,
            _: &dyn Fn(&st::StoredRecord) -> bool,
            _: bool,
        ) -> Result<Vec<String>, WeftonError> {
            unreachable!()
        }
        fn archive_and_prune(
            &self,
            _: &str,
            _: &str,
            _: &dyn Fn(&st::StoredRecord) -> bool,
            _: &mut dyn FnMut(&st::StoredRecord) -> Result<st::InsertRecord, WeftonError>,
        ) -> Result<st::DurableCommit<Vec<String>>, WeftonError> {
            unreachable!()
        }
        fn commit_audited(
            &self,
            _: &[st::AuditedChange],
            _: &[st::AuditObligation],
        ) -> Result<st::DurableCommit<()>, WeftonError> {
            unreachable!()
        }
        fn acquire_file_lock(
            &self,
            _: &std::path::Path,
            _: &st::LockOptions,
        ) -> Result<Box<dyn st::AdvisoryLock>, WeftonError> {
            unreachable!()
        }
    }
    struct ClosureState(ClosureStore);
    impl st::StatePorts for ClosureState {
        fn store(&self) -> &dyn st::StorePort {
            &self.0
        }
        fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
            unreachable!()
        }
        fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
            unreachable!()
        }
        fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
            unreachable!()
        }
        fn project_store(&self, _: &str) -> Result<&dyn st::StorePort, WeftonError> {
            unreachable!()
        }
    }

    #[test]
    fn launch_closure_confirms_only_released_copies() {
        use wefton_review::verify_copy_holds::{
            CheckClosureSource, CopyHoldRecord, REASON_RUNNING, REASON_UNCONFIRMED,
        };
        let row = |copy: &str| st::StoredRecord {
            id: "launch".into(),
            version: 1,
            fields: [("copyPath".into(), JsonValue::String(copy.into()))].into(),
        };
        let state = |rows| Arc::new(ClosureState(ClosureStore { rows }));
        let hold =
            |reason| CopyHoldRecord::new(std::path::PathBuf::from("/tmp/copy"), reason, None);
        // A running hold never confirms: between the hold and the launch
        // row lies a window where no row exists yet for a live run.
        for rows in [vec![], vec![row("/tmp/copy")]] {
            assert!(
                !LaunchClosure(state(rows))
                    .closure_confirmed(&hold(REASON_RUNNING))
                    .unwrap()
            );
        }
        // Anything else confirms exactly when no row names the copy.
        assert!(
            LaunchClosure(state(vec![]))
                .closure_confirmed(&hold(REASON_UNCONFIRMED))
                .unwrap()
        );
        assert!(
            !LaunchClosure(state(vec![row("/tmp/copy")]))
                .closure_confirmed(&hold(REASON_UNCONFIRMED))
                .unwrap()
        );
        assert!(
            LaunchClosure(state(vec![row("/tmp/other")]))
                .closure_confirmed(&hold(REASON_UNCONFIRMED))
                .unwrap()
        );
    }
}

#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
#[path = "n01_check_books_tests.rs"]
mod books_tests;

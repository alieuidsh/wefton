use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::{audit, credentials, filesystem as fs, store};

type R<T> = Result<T, WeftonError>;
type Commit<T> = store::DurableCommit<T>;

fn refusal(message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: message.into(),
        details: BTreeMap::new(),
    }
}

fn collection(name: &str) -> R<()> {
    let resolved = match name {
        "guidance_versions" => "guidance-versions",
        "guidance_heads" => "guidance-heads",
        "budget_reservations" => "budget-reservations",
        "review_copy_bindings" => "review-copy-bindings",
        "review_copy_sequences" => "review-copy-sequences",
        other => other,
    };
    let mut bytes = resolved.bytes();
    if bytes.next().is_some_and(|b| b.is_ascii_lowercase())
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        Ok(())
    } else {
        Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: format!("invalid collection name: {name}"),
            details: BTreeMap::new(),
        })
    }
}

#[derive(Default)]
struct Store {
    reads: AtomicUsize,
    writes: AtomicUsize,
    records: Mutex<HashMap<(String, String), store::StoredRecord>>,
}
impl store::StorePort for Store {
    fn get(&self, name: &str, id: &str) -> R<Option<store::StoredRecord>> {
        collection(name)?;
        self.reads.fetch_add(1, Ordering::SeqCst);
        Ok(self
            .records
            .lock()
            .expect("record map readable")
            .get(&(name.to_string(), id.to_string()))
            .cloned())
    }
    fn list(
        &self,
        name: &str,
        _predicate: &dyn Fn(&store::StoredRecord) -> bool,
    ) -> R<Vec<store::StoredRecord>> {
        collection(name)?;
        self.reads.fetch_add(1, Ordering::SeqCst);
        Ok(vec![])
    }
    fn insert(&self, name: &str, record: &store::InsertRecord) -> R<Commit<store::StoredRecord>> {
        collection(name)?;
        self.writes.fetch_add(1, Ordering::SeqCst);
        let stored = store::StoredRecord {
            id: record.id.clone(),
            version: 1,
            fields: record.fields.clone(),
        };
        let mut records = self.records.lock().expect("record map writable");
        if records.contains_key(&(name.to_string(), record.id.clone())) {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: format!("{name}/{} already exists", record.id),
                details: BTreeMap::new(),
            });
        }
        records.insert((name.to_string(), record.id.clone()), stored.clone());
        Ok(Commit { value: stored })
    }
    fn update(
        &self,
        name: &str,
        _id: &str,
        _version: Option<u64>,
        _mutator: &mut dyn FnMut(&mut store::StoredRecord) -> R<Option<store::StoredRecord>>,
    ) -> R<Commit<store::StoredRecord>> {
        collection(name)?;
        self.writes.fetch_add(1, Ordering::SeqCst);
        Err(refusal("unexpected store write"))
    }
    fn update_many(
        &self,
        name: &str,
        _patches: &[store::VersionedPatch],
    ) -> R<Commit<Vec<store::StoredRecord>>> {
        collection(name)?;
        self.writes.fetch_add(1, Ordering::SeqCst);
        Err(refusal("unexpected store write"))
    }
    fn delete(&self, name: &str, _id: &str, _version: Option<u64>) -> R<Commit<bool>> {
        collection(name)?;
        self.writes.fetch_add(1, Ordering::SeqCst);
        Err(refusal("unexpected store write"))
    }
    fn prune(
        &self,
        name: &str,
        _predicate: &dyn Fn(&store::StoredRecord) -> bool,
        _dry: bool,
    ) -> R<Vec<String>> {
        collection(name)?;
        self.writes.fetch_add(1, Ordering::SeqCst);
        Err(refusal("unexpected store write"))
    }
    fn archive_and_prune(
        &self,
        name: &str,
        archive: &str,
        _predicate: &dyn Fn(&store::StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(&store::StoredRecord) -> R<store::InsertRecord>,
    ) -> R<Commit<Vec<String>>> {
        collection(name)?;
        collection(archive)?;
        self.writes.fetch_add(1, Ordering::SeqCst);
        Err(refusal("unexpected store write"))
    }
    fn acquire_file_lock(
        &self,
        _path: &Path,
        _options: &store::LockOptions,
    ) -> R<Box<dyn store::AdvisoryLock>> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        Err(refusal("unexpected store lock"))
    }
    fn commit_batch(&self, changes: &[store::AuditedChange]) -> R<Commit<()>> {
        store::validate_audited_batch(changes, &[])?;
        self.writes.fetch_add(1, Ordering::SeqCst);
        Err(refusal("unexpected store batch"))
    }
    fn visit(&self, name: &str, _visitor: &mut dyn FnMut(&store::StoredRecord) -> R<()>) -> R<()> {
        collection(name)?;
        self.reads.fetch_add(1, Ordering::SeqCst);
        Err(refusal("unexpected store visit"))
    }
    fn commit_audited(
        &self,
        changes: &[store::AuditedChange],
        obligations: &[store::AuditObligation],
    ) -> R<Commit<()>> {
        store::validate_audited_batch(changes, obligations)?;
        self.writes.fetch_add(1, Ordering::SeqCst);
        Err(refusal("unexpected audited commit"))
    }
}

fn fake_root_identity() -> fs::EntryIdentity {
    fs::EntryIdentity {
        device: 7,
        inode: 7,
        birth_time: std::time::SystemTime::UNIX_EPOCH,
        kind: fs::EntryKind::Directory,
    }
}

fn fake_host_scope() -> wefton_contracts::platform_records::PlatformScope {
    wefton_contracts::platform_records::PlatformScope {
        os: "linux".into(),
        user_identity: "synthetic-fs-user".into(),
        data_dir_identity: "synthetic-fs-data".into(),
        project_id: None,
    }
}

struct FakePinned;

impl fs::PinnedEntry for FakePinned {
    fn identity(&self) -> Option<fs::EntryIdentity> {
        Some(fake_root_identity())
    }
    fn check(&self) -> R<()> {
        Ok(())
    }
    fn check_parents(&self) -> R<()> {
        Ok(())
    }
    fn close(self: Box<Self>) -> R<()> {
        Ok(())
    }
}

struct FakeOwned;

impl fs::RenameDestination for FakeOwned {}

impl fs::OwnedEntry for FakeOwned {
    fn identity(&self) -> fs::EntryIdentity {
        fake_root_identity()
    }
    fn write(&mut self, _bytes: &[u8], _permissions: u32) -> R<()> {
        Ok(())
    }
    fn rename(&mut self, _destination: &mut dyn fs::RenameDestination) -> R<()> {
        Ok(())
    }
    fn remove(self: Box<Self>) -> R<()> {
        Ok(())
    }
}

struct FakeBoundary;

impl fs::FilesystemBoundary for FakeBoundary {
    fn identity(&self) -> fs::EntryIdentity {
        fake_root_identity()
    }
    fn validate_for_launch(&self) -> R<()> {
        Ok(())
    }
    fn lease(&self, _relative: &Path, _options: &fs::LeaseOptions) -> R<Box<dyn fs::PinnedEntry>> {
        Ok(Box::new(FakePinned))
    }
    fn stat(&self, _relative: &Path) -> R<Option<fs::EntryIdentity>> {
        Ok(None)
    }
    fn list(&self, _relative: &Path) -> R<Vec<PathBuf>> {
        Ok(Vec::new())
    }
    fn read(&self, _relative: &Path) -> R<Vec<u8>> {
        Ok(Vec::new())
    }
    fn create_file(
        &self,
        _relative: &Path,
        _bytes: &[u8],
        _permissions: u32,
    ) -> R<Box<dyn fs::OwnedEntry>> {
        Ok(Box::new(FakeOwned))
    }
    fn create_directory(&self, _relative: &Path) -> R<Box<dyn fs::OwnedEntry>> {
        Ok(Box::new(FakeOwned))
    }
    fn acquire_owned(
        &self,
        _relative: &Path,
        _expected: &fs::EntryIdentity,
        _ownership_ref: &str,
    ) -> R<Box<dyn fs::OwnedEntry>> {
        Ok(Box::new(FakeOwned))
    }
    fn read_link(&self, _relative: &Path) -> R<Option<PathBuf>> {
        unreachable!("read_link: not used by this unit")
    }
    fn create_symlink(&self, _relative: &Path, _target: &Path, _directory: bool) -> R<()> {
        unreachable!("create_symlink: not used by this unit")
    }
    fn remove_link(&self, _relative: &Path) -> R<()> {
        unreachable!("remove_link: not used by this unit")
    }
    fn remove_tree(&self, _relative: &Path) -> R<()> {
        unreachable!("remove_tree: not used by this unit")
    }
    fn new_child_destination(&self, _relative: &Path) -> R<Box<dyn fs::RenameDestination>> {
        unreachable!("new_child_destination: not used by this unit")
    }
    fn close(self: Box<Self>) -> R<()> {
        Ok(())
    }
}

#[derive(Default)]
struct Filesystem {
    calls: AtomicUsize,
}
impl Filesystem {
    fn deny<T>(&self) -> R<T> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(refusal("unexpected filesystem access"))
    }
    fn counted<T>(&self, value: T) -> R<T> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(value)
    }
}
impl fs::FilesystemPort for Filesystem {
    fn entry_stat(&self, _path: &Path) -> R<fs::EntryStat> {
        self.deny()
    }
    fn real_path(&self, _path: &Path) -> R<PathBuf> {
        self.deny()
    }
    fn readable_dir(&self, _path: &Path) -> R<bool> {
        self.deny()
    }
    fn current_host_scope(&self) -> R<wefton_contracts::platform_records::PlatformScope> {
        self.counted(fake_host_scope())
    }
    fn checked_path(&self, _path: &Path, _missing: bool) -> R<Box<dyn fs::PinnedEntry>> {
        self.counted(Box::new(FakePinned))
    }
    fn acquire(&self, _request: &fs::AcquisitionRequest) -> R<Box<dyn fs::FilesystemBoundary>> {
        self.counted(Box::new(FakeBoundary))
    }
    fn allocate_disposable_copy(
        &self,
        _source: &fs::AcquisitionRequest,
        _cwd: &Path,
        _parent: &Path,
    ) -> R<fs::DisposableCopy> {
        self.deny()
    }
    fn disk_space(&self, _path: &Path) -> R<(u64, u64)> {
        self.deny()
    }
}

#[derive(Default)]
struct State {
    store: Store,
    filesystem: Filesystem,
    filesystem_requests: AtomicUsize,
}
impl store::StatePorts for State {
    fn store(&self) -> &dyn store::StorePort {
        &self.store
    }
    fn filesystem(&self) -> &dyn fs::FilesystemPort {
        self.filesystem_requests.fetch_add(1, Ordering::SeqCst);
        &self.filesystem
    }
    fn audit(&self) -> &dyn audit::AuditPort {
        panic!("unexpected audit access")
    }
    fn credentials(&self) -> &dyn credentials::CredentialPort {
        panic!("unexpected credential access")
    }
    fn project_store(&self, _project: &str) -> R<&dyn store::StorePort> {
        Err(refusal("unexpected project store access"))
    }
}

#[test]
fn validated_state_refuses_unregistered_native_root_after_lookup() {
    use fs::FilesystemPort;
    use store::StorePort;
    let state = State::default();
    let error =
        super::create_staging(&state, "openai.codex", "op-1").expect_err("unregistered root");
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.message, "owned runtimes root is not configured");
    assert_eq!(
        error.details,
        BTreeMap::from([(
            "reason".into(),
            JsonValue::String("native_stage_root_missing".into())
        )])
    );
    assert_eq!(state.store.reads.load(Ordering::SeqCst), 1);
    assert_eq!(state.store.writes.load(Ordering::SeqCst), 0);
    assert_eq!(state.filesystem_requests.load(Ordering::SeqCst), 0);
    assert_eq!(state.filesystem.calls.load(Ordering::SeqCst), 0);
    let invalid = store::AuditedChange::Delete {
        collection: "native_provenance".into(),
        id: "id".into(),
        version: 1,
    };
    let error = state
        .store
        .commit_batch(std::slice::from_ref(&invalid))
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "invalid collection name: native_provenance");
    let error = state.store.commit_audited(&[invalid], &[]).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "invalid collection name: native_provenance");
    assert_eq!(error.details, BTreeMap::new());
    assert_eq!(state.store.writes.load(Ordering::SeqCst), 0);
    let error = state
        .filesystem
        .real_path(Path::new("/tripwire"))
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "unexpected filesystem access");
    assert_eq!(error.details, BTreeMap::new());
    assert_eq!(state.filesystem.calls.load(Ordering::SeqCst), 1);
    assert_eq!(state.store.get("valid-name", "id").unwrap(), None);
    assert_eq!(state.store.reads.load(Ordering::SeqCst), 2);
}

#[derive(Default)]
struct ExecutionTripwire(AtomicUsize);
impl ExecutionTripwire {
    fn hit(&self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
    fn deny<T>(&self) -> R<T> {
        self.hit();
        Err(refusal("unexpected execution access"))
    }
}

impl wefton_execution_ports::clock::ClockPort for ExecutionTripwire {
    fn now(&self) -> std::time::SystemTime {
        self.hit();
        std::time::UNIX_EPOCH
    }
    fn sleep(&self, _ms: u64) {
        self.hit();
    }
    fn reconcile_clock(
        &self,
        _clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> R<wefton_contracts::platform_policy_records::ClockReconcileResult> {
        self.deny()
    }
    fn elapsed_origin(&self) -> Box<dyn Fn() -> std::time::Duration + Send + Sync> {
        self.hit();
        Box::new(|| std::time::Duration::ZERO)
    }
}

impl wefton_execution_ports::http::HttpPort for ExecutionTripwire {
    fn transfer_from_hosts(
        &self,
        _request: &wefton_execution_ports::http::HttpTransferRequest,
        _hosts: &[String],
        _cancel: Option<&dyn wefton_contracts::turn_contract::CancellationState>,
    ) -> R<wefton_execution_ports::http::HttpTransferResult> {
        self.deny()
    }
    fn transfer(
        &self,
        _request: &wefton_execution_ports::http::HttpTransferRequest,
    ) -> R<wefton_execution_ports::http::HttpTransferResult> {
        self.deny()
    }
}

impl wefton_execution_ports::process::ProcessPort for ExecutionTripwire {
    fn wait_exit(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> R<Option<wefton_execution_ports::process::ChildExit>> {
        self.deny()
    }
    fn spawn_detached(
        &self,
        _request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> R<wefton_contracts::platform_tree_records::ProcessTreeIdentity> {
        self.deny()
    }
    fn spawn(
        &self,
        _request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> R<wefton_execution_ports::process::ChildHandle> {
        self.deny()
    }
    fn check_fresh_identity(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> R<wefton_contracts::platform_tree_records::TreeLivenessResult> {
        self.deny()
    }
    fn sample_activity(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> R<wefton_contracts::activity_event::ProcessActivitySample> {
        self.deny()
    }
    fn close_tree(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> R<wefton_contracts::platform_tree_records::TreeCloseResult> {
        self.deny()
    }
    fn cancellation_requested(&self, _cancel: &str) -> R<bool> {
        self.deny()
    }
}

impl wefton_execution_ports::process::LocalProbePort for ExecutionTripwire {
    fn probe_local_executable(
        &self,
        _request: &wefton_execution_ports::process::LocalProbeRequest,
    ) -> R<wefton_execution_ports::process::LocalProbeResult> {
        self.deny()
    }
    fn is_pid_alive(&self, _pid: u32) -> R<bool> {
        self.deny()
    }
}

impl wefton_execution_ports::isolation_backend::IsolationBackend for ExecutionTripwire {
    fn engine_command(
        &self,
        _argv: &[String],
        _timeout: std::time::Duration,
    ) -> R<(i32, Vec<u8>, Vec<u8>)> {
        self.deny()
    }
    fn engine_command_tail(
        &self,
        _argv: &[String],
        _timeout: std::time::Duration,
        _max_bytes: usize,
    ) -> R<(i32, Vec<u8>, bool)> {
        self.deny()
    }
    fn run_check(
        &self,
        _request: &wefton_execution_ports::isolation_backend::CheckExecutionRequest,
        _clock: &dyn wefton_execution_ports::clock::ClockPort,
        _cancel: &dyn Fn() -> R<bool>,
        _on_output: &mut wefton_execution_ports::isolation_backend::CheckOutputCallback<'_>,
    ) -> R<wefton_execution_ports::isolation_backend::CheckExecutionResult> {
        self.deny()
    }
    fn probe(
        &self,
        _request: &wefton_contracts::platform_records::BackendProbeRequest,
    ) -> R<wefton_contracts::platform_records::BackendProbeResult> {
        self.deny()
    }
    fn spawn(
        &self,
        _request: &wefton_contracts::platform_records::BackendSpawnRequest,
    ) -> wefton_contracts::platform_records::BackendLaunchResult {
        self.hit();
        panic!("unexpected backend spawn")
    }
    fn network_apply(
        &self,
        _request: &wefton_contracts::platform_records::NetworkApplyRequest,
    ) -> R<wefton_execution_ports::isolation_backend::NetworkApplyResult> {
        self.deny()
    }
    fn exec_bounded(
        &self,
        _request: &wefton_contracts::platform_records::BoundedExecRequest,
    ) -> R<wefton_execution_ports::isolation_backend::BoundedExecResult> {
        self.deny()
    }
}

impl wefton_execution_ports::transport::TransportPort for ExecutionTripwire {
    fn open_runtime(
        &self,
        _request: &wefton_execution_ports::transport::RuntimeOpenRequest,
    ) -> R<String> {
        self.deny()
    }
    fn send_turn(
        &self,
        _request: &wefton_contracts::turn_contract::TurnRequest,
        _on_event: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
    ) -> R<wefton_contracts::turn_contract::TurnResult> {
        self.deny()
    }
    fn steer(
        &self,
        _request: &wefton_contracts::steer::SteerRequest,
    ) -> R<wefton_contracts::steer::SteerOutcome> {
        self.deny()
    }
    fn interrupt(
        &self,
        _request: &wefton_contracts::turn_contract::CancellationRequest,
    ) -> R<wefton_contracts::turn_contract::TurnResult> {
        self.deny()
    }
    fn resume_runtime(
        &self,
        _id: &str,
        _request: &wefton_execution_ports::transport::RuntimeOpenRequest,
    ) -> R<String> {
        self.deny()
    }
    fn drain(
        &self,
        _request: &wefton_contracts::turn_contract::CloseRequest,
    ) -> wefton_contracts::turn_contract::CloseResult {
        self.hit();
        panic!("unexpected transport drain")
    }
}

#[test]
fn execution_tripwires_count_and_refuse() {
    use wefton_execution_ports::{
        clock::ClockPort,
        http::HttpPort,
        isolation_backend::IsolationBackend,
        process::{LocalProbePort, ProcessPort},
        transport::TransportPort,
    };
    let clock = ExecutionTripwire::default();
    let http = ExecutionTripwire::default();
    let process = ExecutionTripwire::default();
    let probe = ExecutionTripwire::default();
    let backend = ExecutionTripwire::default();
    let transport = ExecutionTripwire::default();
    assert_eq!(clock.now(), std::time::UNIX_EPOCH);
    let request = wefton_execution_ports::http::HttpTransferRequest {
        expected_sha512_sri: None,
        declared_redirect_host: None,
        source_ref: "http://127.0.0.1:9/artifact".into(),
        staging_destination: std::path::PathBuf::from("fixture"),
        max_bytes: 3,
        deadline: wefton_contracts::platform_records::PlatformDeadline {
            operation_id: "fixture".into(),
            phase: "download".into(),
            remaining_ms: 1,
            absolute_not_after_utc: None,
            clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
        },
    };
    let steer = wefton_contracts::steer::SteerRequest {
        runtime_session_id: "fixture".into(),
        text: "fixture".into(),
        expected_turn_id: None,
    };
    for error in [
        http.transfer(&request).unwrap_err(),
        process.cancellation_requested("fixture").unwrap_err(),
        probe.is_pid_alive(123).unwrap_err(),
        backend
            .engine_command(&[], std::time::Duration::ZERO)
            .unwrap_err(),
        transport.steer(&steer).unwrap_err(),
    ] {
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert_eq!(error.message, "unexpected execution access");
        assert_eq!(error.details, BTreeMap::new());
    }
    for counter in [&clock, &http, &process, &probe, &backend, &transport] {
        assert_eq!(counter.0.load(Ordering::SeqCst), 1);
    }
}

macro_rules! execution_refusals {
    ($(fn $name:ident ($($arg:ident: $ty:ty),*) -> $out:ty;)*) => {
        $(fn $name(&self, $($arg: $ty),*) -> R<$out> { self.deny() })*
    };
}

impl wefton_state_ports::credentials::AgentTokenIssuer for ExecutionTripwire {
    execution_refusals! { fn issue_agent_token(_agent: &str, _project: &str, _ttl: u64) -> String; }
}
impl wefton_state_ports::credentials::AgentTokenVerifier for ExecutionTripwire {
    execution_refusals! { fn verify_agent_token(_token: &str) -> credentials::AgentTokenClaims; }
}
impl fs::LocalFolderGuard for ExecutionTripwire {
    execution_refusals! { fn assert_local_folder(_path: &Path) -> (); }
}
impl wefton_execution_ports::platform::RegistrationPort for ExecutionTripwire {
    execution_refusals! {
        fn plan(_request: &wefton_execution_ports::platform::RegistrationPlanRequest) -> wefton_contracts::platform_recovery_records::RegistrationResult;
        fn apply(_request: &wefton_execution_ports::platform::RegistrationApplyRequest, _claim: &wefton_contracts::platform_tree_records::LifecycleClaim) -> wefton_contracts::platform_recovery_records::RegistrationResult;
        fn disable(_request: &wefton_execution_ports::platform::RegistrationDisableRequest, _claim: &wefton_contracts::platform_tree_records::LifecycleClaim) -> wefton_contracts::platform_recovery_records::RegistrationResult;
        fn remove(_request: &wefton_execution_ports::platform::RegistrationRemoveRequest, _claim: &wefton_contracts::platform_tree_records::LifecycleClaim) -> wefton_contracts::platform_recovery_records::RegistrationResult;
    }
}
impl wefton_execution_ports::process::GitRunPort for ExecutionTripwire {
    execution_refusals! { fn run_git(_cwd: &Path, _args: &[String], _env: &wefton_contracts::child_env::ChildEnvironment, _input: Option<&[u8]>,
    _repo: &wefton_foundation::git_repo::GitRepo) -> wefton_execution_ports::process::GitRunOutput; }
}
impl wefton_execution_ports::process::StatusExclusionPort for ExecutionTripwire {
    fn exclude_from_status(
        &self,
        _repo: &Path,
        _entry: &str,
        _git: &wefton_foundation::git_repo::GitRepo,
    ) -> wefton_execution_ports::process::StatusExcludeOutcome {
        self.hit();
        panic!("unexpected status exclusion")
    }
}
impl wefton_execution_ports::runner_host::RunnerHostPort for ExecutionTripwire {
    execution_refusals! {
        fn daemon_spawn_request(_project: &str) -> wefton_execution_ports::process::ProcessSpawnRequest;
        fn self_pid() -> u32;
        fn process_start_identity(_pid: u32, _timeout: std::time::Duration) -> Option<std::time::SystemTime>;
        fn terminate_tree(_pid: u32, _start: Option<std::time::SystemTime>, _policy: wefton_execution_ports::runner_host::RunnerTerminationPolicy, _timeout: std::time::Duration) -> wefton_execution_ports::runner_host::RunnerTerminationOutcome;
    }
}
impl wefton_execution_ports::os_events::OsEventSource for ExecutionTripwire {
    execution_refusals! {
        fn observe_clock(_clock: &wefton_contracts::platform_policy_records::OperationClock) -> wefton_contracts::platform_policy_records::OperationClock;
        fn run(_scope: &wefton_contracts::platform_records::PlatformScope, _deadline: &wefton_contracts::platform_records::PlatformDeadline, _event: &mut dyn FnMut(wefton_contracts::platform_recovery_records::LifecycleEvent)) -> ();
    }
}
impl wefton_execution_ports::transport::RuntimeProbeInputPort for ExecutionTripwire {
    execution_refusals! { fn context(_runtime: &str) -> wefton_contracts::usage_records::RuntimeProbeContextInput; }
}

struct CompositionFixture {
    state: wefton_state_ports::compose::StateInputs,
    execution: wefton_execution_ports::compose::ExecutionInputs,
    services: std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
    _graph: wefton_feature_ports::compose::ServiceGraph,
    peer: std::sync::Arc<ExecutionTripwire>,
    state_peer: std::sync::Arc<State>,
    fs_peer: std::sync::Arc<Filesystem>,
}
impl CompositionFixture {
    fn new() -> Self {
        use std::sync::Arc;
        let peer = Arc::new(ExecutionTripwire::default());
        let state_peer = Arc::new(State::default());
        let fs_peer = Arc::new(Filesystem::default());
        let graph = wefton_feature_ports::compose::service_graph(1).unwrap();
        let services = Arc::new(wefton_feature_ports::compose::service_handles(&graph));
        let state = wefton_state_ports::compose::StateInputs {
            state: state_peer.clone(),
            filesystem: fs_peer.clone(),
            folder_guard: peer.clone(),
            token_issuer: peer.clone(),
            token_verifier: peer.clone(),
            held: Arc::new(wefton_foundation::redact::held_value_registry()),
            data_dir: PathBuf::from("/synthetic/root"),
        };
        let execution = wefton_execution_ports::compose::ExecutionInputs {
            process: peer.clone(),
            probe: peer.clone(),
            backend: peer.clone(),
            verification_probe: None,
            retained_backend: None,
            registration: peer.clone(),
            http: peer.clone(),
            clock: peer.clone(),
            platform_scope: wefton_contracts::platform_records::PlatformScope {
                // Matches host-state platform_scope(), which sets os to the host OS name.
                os: if cfg!(windows) { "windows" } else { "linux" }.into(),
                user_identity: "synthetic-user".into(),
                data_dir_identity: "synthetic-data".into(),
                project_id: Some("synthetic-project".into()),
            },
            transports: vec![peer.clone()],
            status_exclusion: peer.clone(),
            child_environment: BTreeMap::new(),
            git_run: peer.clone(),
            runner_host: peer.clone(),
            os_events: peer.clone(),
            runtime_probe_inputs: peer.clone(),
        };
        Self {
            state,
            execution,
            services,
            _graph: graph,
            peer,
            state_peer,
            fs_peer,
        }
    }
    fn assembled(&self) -> std::sync::Arc<super::acquire::AcquisitionProvider> {
        super::acquire::assemble_acquisition(
            &self.state,
            &self.execution,
            &self.services,
            "/synthetic/root",
        )
    }
    fn assert_no_effects(&self) {
        assert_eq!(self.peer.0.load(Ordering::SeqCst), 0);
        assert_eq!(self.state_peer.store.reads.load(Ordering::SeqCst), 0);
        assert_eq!(self.state_peer.store.writes.load(Ordering::SeqCst), 0);
        assert_eq!(
            self.state_peer.filesystem_requests.load(Ordering::SeqCst),
            0
        );
        assert_eq!(self.fs_peer.calls.load(Ordering::SeqCst), 0);
    }
}

mod provider;
use provider::current_root_refusal;
mod acceptance_b;

use crate as product;
#[path = "../../tests/it/common/stage_paths.rs"]
mod stage_paths;

//! ACCEPTANCE: board — `runner status` lists tasks.
//! waiting on a worker BLOCKER/PARTIAL reply and notifies the leader once per
//! task revision.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use wefton_agents::runner_svc::{RunnerService, runner_service, runner_status};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::audit::AuditPort;
use wefton_state_ports::credentials::CredentialPort;
use wefton_state_ports::filesystem::FilesystemPort;
use wefton_state_ports::store::{
    AdvisoryLock, DurableCommit, InsertRecord, LockOptions, StatePorts, StorePort, StoredRecord,
};
use wefton_storage::st_audit_log::{AuditLog, AuditLogOptions, open_audit_log};
use wefton_storage::st_store::{FileStore, FileStoreOptions, open_file_store, storage_state_ports};

const PROJECT: &str = "p05";
const OTHER_PROJECT: &str = "p05-other";

fn remove_tree(path: &std::path::Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut stack = vec![path.to_path_buf()];
        while let Some(cur) = stack.pop() {
            let Ok(meta) = std::fs::symlink_metadata(&cur) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                let _ = std::fs::set_permissions(&cur, std::fs::Permissions::from_mode(0o755));
                if let Ok(rd) = std::fs::read_dir(&cur) {
                    for e in rd.flatten() {
                        stack.push(e.path());
                    }
                }
            }
        }
    }
    let _ = std::fs::remove_dir_all(path);
    let _ = std::fs::remove_file(path);
}

struct TempRoot(std::path::PathBuf);

impl TempRoot {
    fn new(prefix: &str) -> Self {
        let parent = std::env::temp_dir();
        let pid = std::process::id();
        for suffix in 0..1000 {
            let path = parent.join(format!("{prefix}-{pid}-{suffix}"));
            match std::fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("create fixture directory: {error}"),
            }
        }
        panic!(
            "1000 fixture directories already exist for {prefix}-{pid} in {}",
            parent.display()
        );
    }
}

impl std::ops::Deref for TempRoot {
    type Target = std::path::Path;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        remove_tree(&self.0);
    }
}

fn unavailable() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "unavailable".into(),
        details: BTreeMap::new(),
    }
}

struct DenyBackend;

impl wefton_execution_ports::isolation_backend::IsolationBackend for DenyBackend {
    fn engine_command(
        &self,
        _argv: &[String],
        _timeout: Duration,
    ) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> {
        Err(unavailable())
    }
    fn probe(
        &self,
        _request: &wefton_contracts::platform_records::BackendProbeRequest,
    ) -> Result<wefton_contracts::platform_records::BackendProbeResult, WeftonError> {
        Err(unavailable())
    }
    fn spawn(
        &self,
        request: &wefton_contracts::platform_records::BackendSpawnRequest,
    ) -> wefton_contracts::platform_records::BackendLaunchResult {
        use wefton_contracts::platform_records::{
            BackendLaunchResult, PlatformError, PlatformErrorClass,
        };
        BackendLaunchResult::Refused(Box::new(PlatformError {
            interface_revision: request.interface_revision.clone(),
            schema_version: request.schema_version,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            class: PlatformErrorClass::Unsupported,
            reason_code: "unsupported".into(),
            retryable: false,
            phase: "spawn".into(),
            deadline_exceeded: false,
            owned_identity: None,
            message_key: "unsupported".into(),
            message_args: BTreeMap::new(),
            remedy_key: "unsupported".into(),
        }))
    }
    fn network_apply(
        &self,
        _request: &wefton_contracts::platform_records::NetworkApplyRequest,
    ) -> Result<wefton_execution_ports::isolation_backend::NetworkApplyResult, WeftonError> {
        Err(unavailable())
    }
    fn exec_bounded(
        &self,
        _request: &wefton_contracts::platform_records::BoundedExecRequest,
    ) -> Result<wefton_execution_ports::isolation_backend::BoundedExecResult, WeftonError> {
        Err(unavailable())
    }
}

struct DenySessions;

impl wefton_feature_ports::sessions::SessionService for DenySessions {
    fn session_command(
        &self,
        _command: &wefton_feature_ports::sessions::SessionCommand,
    ) -> Result<(), WeftonError> {
        Ok(())
    }
    fn start_turn(
        &self,
        _request: &wefton_contracts::turn_contract::TurnRequest,
        _on_event: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
    ) -> Result<wefton_contracts::turn_contract::TurnResult, WeftonError> {
        Err(unavailable())
    }
    fn cancel_turn(
        &self,
        _request: &wefton_contracts::turn_contract::CancellationRequest,
    ) -> Result<wefton_contracts::turn_contract::CloseResult, WeftonError> {
        Err(unavailable())
    }
    fn close_session(
        &self,
        _request: &wefton_contracts::turn_contract::CloseRequest,
    ) -> Result<wefton_contracts::turn_contract::CloseResult, WeftonError> {
        Err(unavailable())
    }
    fn assemble_prompt(
        &self,
        _session_id: &str,
    ) -> Result<wefton_feature_ports::sessions::PromptAssembly, WeftonError> {
        Err(unavailable())
    }
    fn claim_work(
        &self,
        _identity: &wefton_contracts::platform_tree_records::WorkIdentity,
    ) -> Result<wefton_contracts::platform_tree_records::WorkClaimResult, WeftonError> {
        Err(unavailable())
    }
    fn latest_event(
        &self,
        _project_id: &str,
    ) -> Result<wefton_contracts::usage_outcome_records::UsageLifecycleEvent, WeftonError> {
        Err(unavailable())
    }
    fn run_durations(
        &self,
        _project_id: &str,
        _run_ids: &[String],
    ) -> Result<Vec<wefton_feature_ports::sessions::RunDuration>, WeftonError> {
        Err(unavailable())
    }
    fn ask_agent(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<wefton_feature_ports::sessions::AskHandle, WeftonError> {
        Err(unavailable())
    }
    fn begin_ask(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<wefton_feature_ports::sessions::AskHandle, WeftonError> {
        Err(unavailable())
    }
    fn run_status(
        &self,
        _run_id: &str,
    ) -> Result<wefton_feature_ports::sessions::RunRecord, WeftonError> {
        Err(unavailable())
    }
    fn wait_run(
        &self,
        _run_id: &str,
        _timeout: Duration,
    ) -> Result<wefton_feature_ports::sessions::RunRecord, WeftonError> {
        Err(unavailable())
    }
    fn agent_runs(
        &self,
        _agent: Option<&str>,
        _project_id: Option<&str>,
        _finalize: Option<&str>,
        _actor: Option<&str>,
        _force: bool,
        _reason: Option<&str>,
    ) -> Result<Vec<wefton_feature_ports::sessions::RunListRow>, WeftonError> {
        Err(unavailable())
    }
    fn request_status(
        &self,
        _project_id: &str,
        _request_message_id: &str,
    ) -> Result<JsonValue, WeftonError> {
        Err(unavailable())
    }
    fn stop_session(
        &self,
        _agent: &str,
        _actor: &str,
        _project: Option<&str>,
        _grace: Option<Duration>,
        _force_unconfirmed: bool,
    ) -> Result<JsonValue, WeftonError> {
        Err(unavailable())
    }
    fn runner_status(&self, _project_id: &str, _actor: &str) -> Result<JsonValue, WeftonError> {
        Err(unavailable())
    }
}

struct DeadProbe;

impl wefton_execution_ports::process::LocalProbePort for DeadProbe {
    fn probe_local_executable(
        &self,
        _request: &wefton_execution_ports::process::LocalProbeRequest,
    ) -> Result<wefton_execution_ports::process::LocalProbeResult, WeftonError> {
        Err(unavailable())
    }
    fn is_pid_alive(&self, _pid: u32) -> Result<bool, WeftonError> {
        Ok(false)
    }
}

struct HeadlessHost;

impl wefton_execution_ports::runner_host::RunnerHostPort for HeadlessHost {
    fn daemon_spawn_request(
        &self,
        _project_id: &str,
    ) -> Result<wefton_execution_ports::process::ProcessSpawnRequest, WeftonError> {
        Err(unavailable())
    }
    fn self_pid(&self) -> Result<u32, WeftonError> {
        Err(unavailable())
    }
    fn process_start_identity(
        &self,
        _pid: u32,
        _timeout: Duration,
    ) -> Result<Option<std::time::SystemTime>, WeftonError> {
        Ok(Some(std::time::UNIX_EPOCH + Duration::from_millis(10_000)))
    }
    fn terminate_tree(
        &self,
        _pid: u32,
        _expected_start: Option<std::time::SystemTime>,
        _policy: wefton_execution_ports::runner_host::RunnerTerminationPolicy,
        _timeout: Duration,
    ) -> Result<wefton_execution_ports::runner_host::RunnerTerminationOutcome, WeftonError> {
        Err(unavailable())
    }
}

struct DenyProcess;

impl wefton_execution_ports::process::ProcessPort for DenyProcess {
    fn wait_exit(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<Option<wefton_execution_ports::process::ChildExit>, WeftonError> {
        Err(unavailable())
    }
    fn spawn_detached(
        &self,
        _request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError> {
        Err(unavailable())
    }
    fn spawn(
        &self,
        _request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<wefton_execution_ports::process::ChildHandle, WeftonError> {
        Err(unavailable())
    }
    fn check_fresh_identity(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult, WeftonError> {
        Err(unavailable())
    }
    fn sample_activity(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        Err(unavailable())
    }
    fn close_tree(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
        Err(unavailable())
    }
}

struct Fixture {
    _root: TempRoot,
    dir: std::path::PathBuf,
    store: FileStore,
    audit: AuditLog,
    state: Arc<dyn StatePorts>,
}

fn open_state(dir: &std::path::Path) -> (FileStore, AuditLog, Arc<dyn StatePorts>) {
    let store = open_file_store(FileStoreOptions {
        dir: dir.to_path_buf(),
        lock_timeout: Duration::from_secs(1),
        max_cache_bytes: 1024,
    });
    let audit = open_audit_log(AuditLogOptions {
        file: dir.join("audit.jsonl"),
        lock_timeout: Duration::from_secs(1),
        max_segment_bytes: 1024,
    });
    let filesystem =
        wefton_host_state::fs_boundary::host_filesystem_adapter(dir).expect("fixture filesystem");
    let credentials =
        wefton_host_state::signin_store::host_credential_store(dir, vec![]).expect("fixture creds");
    let state: Arc<dyn StatePorts> = Arc::new(storage_state_ports(
        store.clone(),
        audit.clone(),
        Box::new(filesystem),
        Box::new(credentials),
    ));
    (store, audit, state)
}

fn fixture() -> Fixture {
    let root = TempRoot::new("u-p05-blocked-attention");
    // The store root sits under a `projects/<id>` path so project-scoped
    // collections (`tasks`, `runner-*`, `leader-inbox`) route to this store.
    let dir = root.join("projects").join(PROJECT);
    std::fs::create_dir_all(&dir).expect("fixture store dir");
    let (store, audit, state) = open_state(&dir);
    Fixture {
        _root: root,
        dir,
        store,
        audit,
        state,
    }
}

fn mk_runner(state: Arc<dyn StatePorts>) -> RunnerService {
    runner_service(
        state,
        Arc::new(DenyBackend),
        Arc::new(DenySessions),
        Arc::new(wefton_process::clock::NativeClock),
        Arc::new(DeadProbe),
        Arc::new(HeadlessHost),
        Arc::new(DenyProcess),
    )
}

fn fields(pairs: &[(&str, JsonValue)]) -> BTreeMap<String, JsonValue> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), v.clone()))
        .collect()
}

fn partial(summary: &str) -> JsonValue {
    JsonValue::Object(fields(&[
        ("status", JsonValue::String("PARTIAL BLOCKED".into())),
        ("summary", JsonValue::String(summary.into())),
        ("artifacts", JsonValue::Array(vec![])),
        ("checks", JsonValue::Array(vec![])),
        ("at", JsonValue::String("2026-12-14T00:00:00.000Z".into())),
    ]))
}

fn seed_task(
    store: &FileStore,
    id: &str,
    project: &str,
    state: &str,
    blocked: bool,
    report: Option<JsonValue>,
    revision: u64,
) {
    let record = InsertRecord {
        id: id.to_string(),
        fields: fields(&[
            ("projectId", JsonValue::String(project.into())),
            ("state", JsonValue::String(state.into())),
            ("blocked", JsonValue::Bool(blocked)),
            ("partialReport", report.unwrap_or(JsonValue::Null)),
            (
                "reportRevision",
                JsonValue::Number(JsonNumber::Unsigned(revision)),
            ),
            (
                "updatedAt",
                JsonValue::String("2026-12-14T00:00:00.000Z".into()),
            ),
        ]),
    };
    let _ = store.delete("tasks", id, None);
    store.insert("tasks", &record).expect("seed task row");
}

fn seed_fixture(store: &FileStore) {
    seed_task(
        store,
        "task_p05_wait",
        PROJECT,
        "ASSIGNED",
        true,
        Some(partial(
            "BLOCKER: need owner decision on the rollout\nTASK_REPORT task_p05_wait: PARTIAL BLOCKED",
        )),
        3,
    );
    seed_task(
        store,
        "task_p05_inprog",
        PROJECT,
        "IN_PROGRESS",
        false,
        Some(partial("PARTIAL STOPPED: worker gave up after retries")),
        1,
    );
    seed_task(
        store,
        "task_p05_reported",
        PROJECT,
        "REPORTED",
        true,
        Some(partial("BLOCKER: already reported, must not list")),
        2,
    );
    seed_task(store, "task_p05_plain", PROJECT, "ASSIGNED", false, None, 0);
    seed_task(
        store,
        "task_p05_foreign",
        OTHER_PROJECT,
        "ASSIGNED",
        true,
        Some(partial("BLOCKER: another project, must not list")),
        1,
    );
}

fn inbox_pending(store: &FileStore, project: &str) -> Vec<serde_json::Value> {
    let row = store
        .get("leader-inbox", project)
        .expect("read leader inbox")
        .expect("leader inbox row exists after a waiting task is seen");
    let payload = match row.fields.get("payload") {
        Some(JsonValue::String(payload)) => payload.clone(),
        other => panic!("leader inbox payload is a string, got: {other:?}"),
    };
    let value: serde_json::Value = serde_json::from_str(&payload).expect("inbox payload is JSON");
    value["pending"].as_array().cloned().unwrap_or_default()
}

fn escalation_count(store: &FileStore) -> usize {
    store
        .list("runner-escalation", &|_| true)
        .expect("read escalation rows")
        .len()
}

/// Fault injector for the fail-closed test: every collection still goes to the
/// real file store except `tasks` list reads, which fail. The failure travels
/// the production path (`board.rs` list → empty waiting + stable reason).
struct TasksDownStore {
    inner: FileStore,
}

fn tasks_down_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: "tasks list unavailable".into(),
        details: BTreeMap::from([(
            "reason".to_string(),
            JsonValue::String("injected_list_failure".into()),
        )]),
    }
}

impl StorePort for TasksDownStore {
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        self.inner.get(collection, id)
    }
    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        if collection == "tasks" {
            return Err(tasks_down_error());
        }
        self.inner.list(collection, predicate)
    }
    fn insert(
        &self,
        collection: &str,
        record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.inner.insert(collection, record)
    }
    fn update(
        &self,
        collection: &str,
        id: &str,
        expected: Option<u64>,
        mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.inner.update(collection, id, expected, mutator)
    }
    fn update_many(
        &self,
        collection: &str,
        patches: &[wefton_state_ports::store::VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        self.inner.update_many(collection, patches)
    }
    fn delete(
        &self,
        collection: &str,
        id: &str,
        expected: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        self.inner.delete(collection, id, expected)
    }
    fn prune(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
        dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        self.inner.prune(collection, predicate, dry_run)
    }
    fn archive_and_prune(
        &self,
        collection: &str,
        archive_collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
        summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        self.inner
            .archive_and_prune(collection, archive_collection, predicate, summarize)
    }
    fn commit_batch(
        &self,
        changes: &[wefton_state_ports::store::AuditedChange],
    ) -> Result<DurableCommit<()>, WeftonError> {
        self.inner.commit_batch(changes)
    }
    fn commit_audited(
        &self,
        changes: &[wefton_state_ports::store::AuditedChange],
        obligations: &[wefton_state_ports::store::AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        self.inner.commit_audited(changes, obligations)
    }
    fn acquire_file_lock(
        &self,
        lock_file: &std::path::Path,
        options: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        self.inner.acquire_file_lock(lock_file, options)
    }
}

struct TasksDownState {
    store: TasksDownStore,
    audit: AuditLog,
    filesystem: Box<dyn FilesystemPort>,
    credentials: Box<dyn CredentialPort>,
}

impl StatePorts for TasksDownState {
    fn store(&self) -> &dyn StorePort {
        &self.store
    }
    fn project_store(&self, _project_id: &str) -> Result<&dyn StorePort, WeftonError> {
        Ok(&self.store)
    }
    fn audit(&self) -> &dyn AuditPort {
        &self.audit
    }
    fn filesystem(&self) -> &dyn FilesystemPort {
        self.filesystem.as_ref()
    }
    fn credentials(&self) -> &dyn CredentialPort {
        self.credentials.as_ref()
    }
}

#[test]
fn waiting_lists_open_blocked_tasks_and_notifies_once() {
    let fixture = fixture();
    seed_fixture(&fixture.store);
    let runner = mk_runner(fixture.state.clone());
    let status = runner_status(&runner, PROJECT, "human:test").expect("status");
    assert_eq!(status.waiting_on_human_error, None);
    let waiting = &status.waiting_on_human;
    assert_eq!(
        waiting
            .iter()
            .map(|row| row.task_id.clone())
            .collect::<Vec<_>>(),
        ["task_p05_inprog", "task_p05_wait"],
        "only open tasks with blocked=true or a partial report, sorted: {waiting:?}"
    );
    let wait = waiting
        .iter()
        .find(|row| row.task_id == "task_p05_wait")
        .expect("blocked ASSIGNED task is listed");
    assert_eq!(wait.state, "ASSIGNED");
    assert!(wait.blocked);
    assert_eq!(
        wait.blocker_line,
        "BLOCKER: need owner decision on the rollout"
    );
    assert_eq!(wait.report_revision, 3);
    assert_eq!(wait.updated_at.as_deref(), Some("2026-12-14T00:00:00.000Z"));
    let inprog = waiting
        .iter()
        .find(|row| row.task_id == "task_p05_inprog")
        .expect("IN_PROGRESS task with a partial report is listed");
    assert_eq!(
        inprog.blocker_line,
        "PARTIAL STOPPED: worker gave up after retries"
    );
    assert!(
        fixture
            .store
            .get("runner-escalation", "p05:waiting-on-human:task_p05_wait:3")
            .expect("read escalation")
            .is_some(),
        "one escalation per waiting task revision"
    );
    assert_eq!(
        escalation_count(&fixture.store),
        2,
        "one escalation per waiting task revision"
    );
    let pending = inbox_pending(&fixture.store, PROJECT);
    let notices: Vec<_> = pending
        .iter()
        .filter(|notice| notice["kind"] == "waiting_on_human")
        .collect();
    assert_eq!(notices.len(), 2, "one notice per waiting task: {pending:?}");
    let text = notices
        .iter()
        .find(|notice| {
            notice["text"]
                .as_str()
                .is_some_and(|text| text.contains("task_p05_wait"))
        })
        .expect("notice names the waiting task");
    let text = text["text"].as_str().unwrap();
    assert!(text.contains("BLOCKER: need owner decision on the rollout"));
    assert!(
        text.contains("任務") && text.contains("等待"),
        "notice is bilingual: {text}"
    );
}

#[test]
fn second_status_read_dedupes_and_new_revision_notifies_again() {
    let fixture = fixture();
    seed_task(
        &fixture.store,
        "task_p05_wait",
        PROJECT,
        "ASSIGNED",
        true,
        Some(partial("BLOCKER: need owner decision on the rollout")),
        3,
    );
    let runner = mk_runner(fixture.state.clone());
    runner_status(&runner, PROJECT, "human:test").expect("first status");
    runner_status(&runner, PROJECT, "human:test").expect("second status");
    assert_eq!(
        escalation_count(&fixture.store),
        1,
        "a repeated status read sends no second notice"
    );
    assert_eq!(
        inbox_pending(&fixture.store, PROJECT).len(),
        1,
        "the leader inbox holds exactly one notice after two reads"
    );
    seed_task(
        &fixture.store,
        "task_p05_wait",
        PROJECT,
        "ASSIGNED",
        true,
        Some(partial("BLOCKER: still need the owner decision")),
        4,
    );
    let status = runner_status(&runner, PROJECT, "human:test").expect("third status");
    assert_eq!(status.waiting_on_human.len(), 1);
    assert_eq!(status.waiting_on_human[0].report_revision, 4);
    assert_eq!(
        escalation_count(&fixture.store),
        2,
        "a new PARTIAL revision notifies exactly once more"
    );
    assert_eq!(inbox_pending(&fixture.store, PROJECT).len(), 2);
}

#[test]
fn unreadable_task_store_fails_closed() {
    let fixture = fixture();
    seed_fixture(&fixture.store);
    let down = TasksDownState {
        store: TasksDownStore {
            inner: fixture.store.clone(),
        },
        audit: fixture.audit.clone(),
        filesystem: Box::new(
            wefton_host_state::fs_boundary::host_filesystem_adapter(&fixture.dir)
                .expect("fixture filesystem"),
        ),
        credentials: Box::new(
            wefton_host_state::signin_store::host_credential_store(&fixture.dir, vec![])
                .expect("fixture creds"),
        ),
    };
    let runner = mk_runner(Arc::new(down));
    let status = runner_status(&runner, PROJECT, "human:test").expect("status stays green");
    assert!(
        status.waiting_on_human.is_empty(),
        "an unreadable store never prints a silent empty list: {:?}",
        status.waiting_on_human
    );
    assert_eq!(
        status.waiting_on_human_error.as_deref(),
        Some("waiting_on_human_unavailable")
    );
}

#[test]
fn waiting_shows_last_blocker_when_no_partial_report() {
    let fixture = fixture();
    // A worker question arrives as a BLOCKER: first line with no TASK_REPORT
    // line, so recovery settlement stores lastBlocker and no partialReport.
    let record = InsertRecord {
        id: "task_p05_question".to_string(),
        fields: fields(&[
            ("projectId", JsonValue::String(PROJECT.into())),
            ("state", JsonValue::String("ASSIGNED".into())),
            ("blocked", JsonValue::Bool(true)),
            ("partialReport", JsonValue::Null),
            (
                "lastBlocker",
                JsonValue::Object(fields(&[(
                    "text",
                    JsonValue::String("BLOCKER: need leader decisions on D, T and N".into()),
                )])),
            ),
            ("reportRevision", JsonValue::Number(JsonNumber::Unsigned(0))),
            (
                "updatedAt",
                JsonValue::String("2026-12-14T00:00:00.000Z".into()),
            ),
        ]),
    };
    fixture
        .store
        .insert("tasks", &record)
        .expect("seed blocked task row");
    let runner = mk_runner(fixture.state.clone());
    let status = runner_status(&runner, PROJECT, "human:test").expect("status");
    let row = status
        .waiting_on_human
        .iter()
        .find(|row| row.task_id == "task_p05_question")
        .expect("blocked task without a partial report is listed");
    assert!(
        row.blocker_line.contains("need leader decisions"),
        "the stored blocker is shown, not (no BLOCKER line): {}",
        row.blocker_line
    );
}

#[test]
fn continuing_partial_does_not_wait_for_the_leader_and_parked_report_names_its_reader() {
    let fixture = fixture();
    seed_fixture(&fixture.store);
    fixture
        .store
        .update("tasks", "task_p05_inprog", None, &mut |row| {
            row.fields.insert(
                "lastTurnOutcome".into(),
                JsonValue::String("partial".into()),
            );
            row.fields.insert(
                "loopguard".into(),
                JsonValue::Object(fields(&[
                    ("hopsUsed", JsonValue::Number(JsonNumber::Unsigned(1))),
                    ("hopsMax", JsonValue::Number(JsonNumber::Unsigned(8))),
                ])),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    let runner = mk_runner(fixture.state.clone());
    let before = fixture
        .store
        .get("tasks", "task_p05_inprog")
        .unwrap()
        .unwrap();
    let status = runner_status(&runner, PROJECT, "human:test").unwrap();
    assert!(
        !status
            .waiting_on_human
            .iter()
            .any(|row| row.task_id == "task_p05_inprog")
    );
    assert!(
        !inbox_pending(&fixture.store, PROJECT).iter().any(|notice| {
            notice["text"]
                .as_str()
                .is_some_and(|text| text.contains("task_p05_inprog"))
        })
    );
    assert_eq!(
        fixture
            .store
            .get("tasks", "task_p05_inprog")
            .unwrap()
            .unwrap(),
        before
    );
    fixture
        .store
        .update("tasks", "task_p05_inprog", None, &mut |row| {
            if let Some(JsonValue::Object(guard)) = row.fields.get_mut("loopguard") {
                guard.insert(
                    "hopsUsed".into(),
                    JsonValue::Number(JsonNumber::Unsigned(8)),
                );
            }
            Ok(Some(row.clone()))
        })
        .unwrap();
    let status = runner_status(&runner, PROJECT, "human:test").unwrap();
    assert!(
        status
            .waiting_on_human
            .iter()
            .any(|row| row.task_id == "task_p05_inprog")
    );
    let pending = inbox_pending(&fixture.store, PROJECT);
    let notice = pending
        .iter()
        .find_map(|notice| {
            notice["text"]
                .as_str()
                .filter(|text| text.contains("task_p05_inprog"))
        })
        .unwrap();
    assert!(
        notice.contains("worker replied") && notice.contains("The leader decides"),
        "{notice}"
    );
    assert!(!notice.contains("waits on a worker"), "{notice}");
    let command = wefton_foundation::next_command::command(&[
        "task".into(),
        "show".into(),
        "task_p05_inprog".into(),
        "--project".into(),
        PROJECT.into(),
        "--actor".into(),
        "human:test".into(),
    ]);
    assert!(notice.ends_with(&command), "{notice}");
}

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use wefton_feature_ports::maintenance::MaintenanceService;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

mod history;
mod release_hook;

pub use history::{append_audit_only_pass, assert_single_segment_scan, bury_under_noise};
use release_hook::ReleaseHookState;

pub struct Fixture {
    pub _temp: tempfile::TempDir,
    pub root: PathBuf,
    pub state: Arc<wefton_storage::st_store::StorageStatePorts>,
    pub process: Arc<wefton_process::tree_supervision::NativeTreeSupervisor>,
    pub _graph: wefton_feature_ports::compose::ServiceGraph,
    pub handles: wefton_feature_ports::compose::ServiceHandles,
}

pub fn setup(tag: &str) -> Fixture {
    let temp = tempfile::Builder::new()
        .prefix("F30 資料 ")
        .tempdir()
        .expect("acceptance temp dir");
    setup_with_segment_size(tag, 5_000_000, temp)
}

pub fn setup_long_history(tag: &str) -> Fixture {
    // Unkeyed appends validate the active segment on every write.
    // Keep all the real syncs and rotations without queueing thousands
    // of writes on the build disk when private tmpfs space is available.
    use std::os::unix::fs::PermissionsExt;
    let mut scratch = tempfile::Builder::new();
    scratch
        .prefix("F30 資料 ")
        .permissions(std::fs::Permissions::from_mode(0o700));
    let temp = scratch
        .tempdir_in("/dev/shm")
        .ok()
        .filter(|dir| {
            wefton_process::space_disk::disk_free_bytes(dir.path())
                .is_some_and(|free| free >= 128 << 20)
        })
        .unwrap_or_else(|| scratch.tempdir().expect("long history temp dir"));
    setup_with_segment_size(tag, 16 * 1024, temp)
}

fn setup_with_segment_size(tag: &str, max_segment_bytes: u64, temp: tempfile::TempDir) -> Fixture {
    let root = temp.path().canonicalize().expect("canonical data dir");
    // A scheduled pass writes audit events, which take the obligations lock
    // under locks/; create it the way bootstrap does for an installed data dir.
    std::fs::create_dir_all(root.join("locks")).expect("locks dir");
    println!("F-MAINTENANCE-30 {tag} data_dir={}", root.display());
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: root.clone(),
            lock_timeout: Duration::from_secs(2),
            max_cache_bytes: 0,
        });
    let audit = wefton_storage::st_audit_log::open_audit_log(
        wefton_storage::st_audit_log::AuditLogOptions {
            file: root.join("audit.log"),
            lock_timeout: Duration::from_secs(2),
            max_segment_bytes,
        },
    );
    let fs = Arc::new(
        wefton_host_state::fs_boundary::host_filesystem_adapter(&root)
            .expect("bind filesystem adapter"),
    );
    let creds = wefton_host_state::signin_store::host_credential_store(&root, vec![])
        .expect("open credential store");
    let state = Arc::new(wefton_storage::st_store::storage_state_ports(
        store,
        audit,
        Box::new(fs.as_ref().clone()),
        Box::new(creds),
    ));
    let process = Arc::new(wefton_process::tree_supervision::native_tree_supervisor(
        false,
    ));
    let graph = wefton_feature_ports::compose::service_graph(16).expect("production service graph");
    let handles = wefton_feature_ports::compose::service_handles(&graph);
    Fixture {
        _temp: temp,
        root,
        state,
        process,
        _graph: graph,
        handles,
    }
}

pub struct FakeClock {
    pub now: Arc<std::sync::Mutex<SystemTime>>,
}

impl wefton_execution_ports::clock::ClockPort for FakeClock {
    fn now(&self) -> SystemTime {
        *self.now.lock().unwrap()
    }
    fn sleep(&self, _ms: u64) {}
    fn reconcile_clock(
        &self,
        _clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "test clock cannot reconcile".into(),
            details: Default::default(),
        })
    }
}

pub const SCHEDULE_PROJECT: &str = "project_0123456789abcdef0123456789abcdef";

pub struct StubProjects;

fn stub_unused(feature: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: format!("F30 stub has no {feature}"),
        details: std::collections::BTreeMap::from([(
            "reason".to_string(),
            JsonValue::String("f30_stub_unused".to_string()),
        )]),
    }
}

fn stub_limits() -> JsonValue {
    use wefton_foundation::core_error::JsonNumber;
    let days = |value| JsonValue::Number(JsonNumber::Unsigned(value));
    let retention = std::collections::BTreeMap::from([
        ("run_log_days".to_string(), days(14)),
        ("temp_days".to_string(), days(7)),
        ("reports_days".to_string(), days(90)),
        ("reports_max_mb".to_string(), days(200)),
        ("review_copies_retained_days".to_string(), days(14)),
        ("review_copies_retained_max_mb".to_string(), days(2048)),
    ]);
    JsonValue::Object(
        [
            (
                "maintenance".to_string(),
                JsonValue::Object(
                    [("interval_hours".to_string(), days(6))]
                        .into_iter()
                        .collect(),
                ),
            ),
            ("retention".to_string(), JsonValue::Object(retention)),
        ]
        .into_iter()
        .collect(),
    )
}

impl wefton_feature_ports::projects::ProjectService for StubProjects {
    fn projects(&self) -> Result<Vec<wefton_feature_ports::projects::ProjectRecord>, WeftonError> {
        Err(stub_unused("projects"))
    }
    fn worktrees(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_feature_ports::projects::WorktreeRecord>, WeftonError> {
        Err(stub_unused("worktrees"))
    }
    fn select_environment(
        &self,
        _project_id: &str,
    ) -> Result<wefton_feature_ports::projects::EnvironmentSelection, WeftonError> {
        Err(stub_unused("select_environment"))
    }
    fn set_sandbox(
        &self,
        _request: &wefton_feature_ports::projects::SandboxSetRequest,
        _mutate: Option<&mut wefton_feature_ports::projects::SandboxMutation>,
    ) -> Result<wefton_feature_ports::projects::ProjectSandbox, WeftonError> {
        Err(stub_unused("set_sandbox"))
    }
    fn active_worktree_count(&self, _project_id: &str) -> Result<usize, WeftonError> {
        Err(stub_unused("active_worktree_count"))
    }
    fn open_project(
        &self,
        _name: &str,
        _repo: Option<&str>,
        _policy: Option<JsonValue>,
        _actor: &str,
    ) -> Result<wefton_feature_ports::projects::ProjectRecord, WeftonError> {
        Err(stub_unused("open_project"))
    }
    fn get_project(
        &self,
        project_id: &str,
    ) -> Result<wefton_feature_ports::projects::ProjectRecord, WeftonError> {
        if project_id != SCHEDULE_PROJECT {
            return Err(stub_unused("get_project"));
        }
        Ok(wefton_feature_ports::projects::ProjectRecord {
            id: SCHEDULE_PROJECT.to_string(),
            name: "f30".to_string(),
            repo: None,
            policy: JsonValue::Null,
            created_at: SystemTime::UNIX_EPOCH,
        })
    }
    fn effective_project_limits(&self, project_id: &str) -> Result<JsonValue, WeftonError> {
        if project_id != SCHEDULE_PROJECT {
            return Err(stub_unused("effective_project_limits"));
        }
        Ok(stub_limits())
    }
}

pub fn coordinator_with(
    fixture: &Fixture,
    clock: Arc<dyn wefton_execution_ports::clock::ClockPort>,
    projects: Arc<dyn wefton_feature_ports::projects::ProjectService>,
) -> wefton_maintenance::ops_maintenance::MaintenanceCoordinator {
    let state: Arc<dyn wefton_state_ports::store::StatePorts> = fixture.state.clone();
    coordinator_with_state(fixture, state, clock, projects)
}

pub fn coordinator_with_state(
    fixture: &Fixture,
    state: Arc<dyn wefton_state_ports::store::StatePorts>,
    clock: Arc<dyn wefton_execution_ports::clock::ClockPort>,
    projects: Arc<dyn wefton_feature_ports::projects::ProjectService>,
) -> wefton_maintenance::ops_maintenance::MaintenanceCoordinator {
    use wefton_feature_ports::agents::AgentService;
    use wefton_feature_ports::images::ImageService;
    use wefton_feature_ports::messages::MessageService;
    use wefton_feature_ports::models::ModelService;
    use wefton_feature_ports::plugins::PluginService;
    use wefton_feature_ports::usage::UsageService;
    let process: Arc<dyn wefton_execution_ports::process::ProcessPort> = fixture.process.clone();
    let agents: Arc<dyn AgentService> = Arc::new(fixture.handles.clone());
    let plugins: Arc<dyn PluginService> = Arc::new(fixture.handles.clone());
    let models: Arc<dyn ModelService> = Arc::new(fixture.handles.clone());
    let probe: Arc<dyn wefton_execution_ports::process::LocalProbePort> =
        Arc::new(wefton_process::runtime_probe::LocalExecutableProbe);
    let messages: Arc<dyn MessageService> = Arc::new(fixture.handles.clone());
    let images: Arc<dyn ImageService> = Arc::new(fixture.handles.clone());
    let usage: Arc<dyn UsageService> = Arc::new(fixture.handles.clone());
    wefton_maintenance::ops_maintenance::maintenance_coordinator(
        state,
        process,
        agents,
        (plugins, models, probe, messages),
        projects,
        images,
        usage,
        clock,
    )
    .with_data_dir(fixture.root.clone())
}

pub fn project_record() -> wefton_feature_ports::projects::ProjectRecord {
    wefton_feature_ports::projects::ProjectRecord {
        id: "f30-project".to_string(),
        name: "f30".to_string(),
        repo: None,
        policy: JsonValue::Null,
        created_at: SystemTime::now(),
    }
}

pub fn smoke_request() -> wefton_maintenance::ops_smoke::SmokeRequest {
    wefton_maintenance::ops_smoke::SmokeRequest {
        project_id: "f30-project".to_string(),
        actor: "human:operator".to_string(),
        agent_ref: None,
        runtime_id: None,
        timeout_s: 120,
        ignore_quota: false,
    }
}

pub fn seed(fixture: &Fixture, name: &str, bytes: &[u8]) {
    std::fs::write(fixture.root.join(name), bytes).expect("seed file");
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct SnapshotEntry {
    pub kind: String,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub len: u64,
    pub bytes: Vec<u8>,
}

pub fn snapshot(root: &Path) -> Vec<(String, SnapshotEntry)> {
    use std::os::unix::fs::MetadataExt;
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let mut entries = std::fs::read_dir(&dir)
            .expect("read data dir")
            .collect::<Result<Vec<_>, _>>()
            .expect("dir entries");
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let path = entry.path();
            let rel = path
                .strip_prefix(root)
                .expect("relative path")
                .to_string_lossy()
                .into_owned();
            let file_type = entry.file_type().expect("entry type");
            let meta = std::fs::symlink_metadata(&path).expect("entry metadata");
            let kind = if file_type.is_dir() {
                "dir"
            } else if file_type.is_file() {
                "file"
            } else if file_type.is_symlink() {
                "symlink"
            } else {
                "other"
            };
            if file_type.is_dir() {
                stack.push(path.clone());
            }
            out.push((
                rel,
                SnapshotEntry {
                    kind: kind.to_string(),
                    mode: meta.mode(),
                    uid: meta.uid(),
                    gid: meta.gid(),
                    len: meta.len(),
                    bytes: if file_type.is_file() {
                        std::fs::read(&path).expect("read file")
                    } else {
                        Vec::new()
                    },
                },
            ));
        }
    }
    out.sort();
    out
}

pub fn assert_unchanged(before: &[(String, SnapshotEntry)], root: &Path, test: &str) {
    let after = snapshot(root);
    assert_eq!(
        before,
        after.as_slice(),
        "F30 {test}: data directory changed"
    );
}

pub fn assert_refusal(error: &WeftonError, reason: &str, test: &str) {
    assert_eq!(
        error.code,
        ErrorCode::Unsupported,
        "F30 {test}: expected Unsupported"
    );
    assert_eq!(
        error.message, "not supported in this release",
        "F30 {test}: message mismatch"
    );
    let reason_matches =
        matches!(error.details.get("reason"), Some(JsonValue::String(value)) if value == reason);
    assert!(reason_matches, "F30 {test}: reason mismatch");
}

pub fn pass_count(fixture: &Fixture, project: &str) -> usize {
    use wefton_state_ports::store::StatePorts;
    fixture
        .state
        .audit()
        .read_since(0, &mut |_| {})
        .expect("F30: read audit")
        .iter()
        .filter(|record| {
            record.action == "maintenance.pass"
                && matches!(&record.scope, JsonValue::String(scope) if scope == project)
        })
        .count()
}

pub fn stored_last_pass(fixture: &Fixture, project: &str) -> Option<SystemTime> {
    use wefton_foundation::core_error::JsonNumber;
    use wefton_state_ports::store::StatePorts;
    let record = fixture
        .state
        .store()
        .get("maintenance-last-pass", project)
        .expect("F30: read last-pass index")?;
    let number = |field: &str| match record.fields.get(field) {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => Some(*value),
        _ => None,
    };
    Some(
        SystemTime::UNIX_EPOCH
            + Duration::new(
                number("pass_at_secs").expect("F30: index secs"),
                u32::try_from(number("pass_at_nanos").expect("F30: index nanos"))
                    .expect("F30: index nanos range"),
            ),
    )
}

/// Projects service for timer and coordinator construction. The stub type
/// stays inside the support module so acceptance entry files never name it
/// (check-acceptance bans Stub*/Fake* identifiers outside `harness::`).
pub fn stub_projects() -> Arc<dyn wefton_feature_ports::projects::ProjectService> {
    Arc::new(StubProjects)
}

/// First caller for the release-gap test: a coordinator whose maintenance
/// lock runs a second due-check synchronously at the release-to-index point.
/// Returns the first coordinator plus the slot holding the second outcome.
/// Hook strings stay identical to the inlined version so failure messages do
/// not change.
pub fn coordinator_with_release_hook(
    fixture: &Fixture,
    now: Arc<std::sync::Mutex<SystemTime>>,
) -> (
    wefton_maintenance::ops_maintenance::MaintenanceCoordinator,
    Arc<std::sync::Mutex<Option<wefton_feature_ports::maintenance::ScheduledMaintenance>>>,
) {
    let second_coord = schedule_coordinator(fixture, now.clone());
    let second_outcome: Arc<
        std::sync::Mutex<Option<wefton_feature_ports::maintenance::ScheduledMaintenance>>,
    > = Arc::new(std::sync::Mutex::new(None));
    let slot = second_outcome.clone();
    let inner: Arc<dyn wefton_state_ports::store::StatePorts> = fixture.state.clone();
    let hooked: Arc<dyn wefton_state_ports::store::StatePorts> = Arc::new(ReleaseHookState::new(
        inner,
        Box::new(move || {
            let outcome = second_coord
                .schedule_maintenance(SCHEDULE_PROJECT)
                .expect("F30 schedule_release_gap_runs_exactly_one_pass: second due-check runs");
            *slot.lock().unwrap() = Some(outcome);
        }),
    ));
    let clock: Arc<dyn wefton_execution_ports::clock::ClockPort> = Arc::new(FakeClock { now });
    let first_coord = coordinator_with_state(fixture, hooked, clock, stub_projects());
    (first_coord, second_outcome)
}

/// Stale-window caller for the stale-reader test: caller B (a plain
/// coordinator over the same store, audit log and clock) runs a full pass
/// inside caller A's lock acquire, so A crosses exactly the stale-read
/// window with no sleeps and no timing dependence.
pub fn coordinator_with_acquire_hook(
    fixture: &Fixture,
    now: Arc<std::sync::Mutex<SystemTime>>,
) -> wefton_maintenance::ops_maintenance::MaintenanceCoordinator {
    let plain = schedule_coordinator(fixture, now.clone());
    let inner: Arc<dyn wefton_state_ports::store::StatePorts> = fixture.state.clone();
    let hooked: Arc<dyn wefton_state_ports::store::StatePorts> =
        Arc::new(ReleaseHookState::with_acquire_hook(
            inner,
            Box::new(move || {
                let outcome = plain
                    .schedule_maintenance(SCHEDULE_PROJECT)
                    .expect("F30 schedule_stale_pre_lock_reader_goes_not_due: B runs");
                assert_eq!(
                    outcome.outcome,
                    wefton_feature_ports::maintenance::ScheduleOutcome::Ran,
                    "F30 schedule_stale_pre_lock_reader_goes_not_due: B runs the pass"
                );
            }),
        ));
    let clock: Arc<dyn wefton_execution_ports::clock::ClockPort> = Arc::new(FakeClock { now });
    coordinator_with_state(fixture, hooked, clock, stub_projects())
}

pub fn schedule_coordinator(
    fixture: &Fixture,
    now: Arc<std::sync::Mutex<SystemTime>>,
) -> wefton_maintenance::ops_maintenance::MaintenanceCoordinator {
    use wefton_state_ports::store::StatePorts;
    fixture
        .state
        .store()
        .insert(
            "projects",
            &wefton_state_ports::store::InsertRecord {
                id: SCHEDULE_PROJECT.to_string(),
                fields: [("name".to_string(), JsonValue::String("f30".to_string()))]
                    .into_iter()
                    .collect(),
            },
        )
        .expect("F30: seed schedule project");
    let clock: Arc<dyn wefton_execution_ports::clock::ClockPort> = Arc::new(FakeClock { now });
    let projects: Arc<dyn wefton_feature_ports::projects::ProjectService> = Arc::new(StubProjects);
    coordinator_with(fixture, clock, projects)
}

pub struct EmptyAgents;

impl wefton_feature_ports::agents::AgentService for EmptyAgents {
    fn roster(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_feature_ports::agents::AgentRosterEntry>, WeftonError> {
        Err(stub_unused("roster"))
    }
    fn current_leader(&self, _project_id: &str) -> Result<Option<String>, WeftonError> {
        Err(stub_unused("current_leader"))
    }
    fn admitted_work(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_feature_ports::agents::AdmittedWorkSummary>, WeftonError> {
        Err(stub_unused("admitted_work"))
    }
    fn bindings(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_contracts::usage_records::UsageBinding>, WeftonError> {
        Err(stub_unused("bindings"))
    }
    fn capabilities(
        &self,
        _runtime_id: &str,
    ) -> Result<Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>, WeftonError> {
        Err(stub_unused("capabilities"))
    }
    fn wait_agent_lock(
        &self,
        _request: &wefton_feature_ports::agents::AgentLockRequest,
        _wait: Duration,
    ) -> Result<Box<dyn wefton_feature_ports::agents::AgentLockHandle>, WeftonError> {
        Err(stub_unused("wait_agent_lock"))
    }
    fn get_agent(&self, _agent_id: &str) -> Result<JsonValue, WeftonError> {
        Err(stub_unused("get_agent"))
    }
    fn resolve_agent_id(
        &self,
        _reference: &str,
        _project_id: Option<&str>,
    ) -> Result<String, WeftonError> {
        Err(stub_unused("resolve_agent_id"))
    }
    fn list_agent_rows(
        &self,
        _project_id: &str,
        _status: Option<&str>,
        _role: Option<&str>,
        _all: bool,
    ) -> Result<Vec<JsonValue>, WeftonError> {
        Ok(Vec::new())
    }
    fn spawn_agent(
        &self,
        _request: &wefton_feature_ports::agents::SpawnRequest,
    ) -> Result<JsonValue, WeftonError> {
        Err(stub_unused("spawn_agent"))
    }
    fn retire_agent(
        &self,
        _request: &wefton_feature_ports::agents::RetireRequest,
    ) -> Result<Vec<JsonValue>, WeftonError> {
        Err(stub_unused("retire_agent"))
    }
    fn get_agent_refs(&self, _agent_id: &str) -> Result<Vec<JsonValue>, WeftonError> {
        Err(stub_unused("get_agent_refs"))
    }
    fn inspect_agent(&self, _agent_id: &str, _limit: u32) -> Result<JsonValue, WeftonError> {
        Err(stub_unused("inspect_agent"))
    }
    fn leader_status(&self, _project_id: &str) -> Result<JsonValue, WeftonError> {
        Err(stub_unused("leader_status"))
    }
    fn transfer_leadership(
        &self,
        _project_id: &str,
        _actor: &str,
        _target_agent_id: &str,
        _expected_epoch: u64,
    ) -> Result<JsonValue, WeftonError> {
        Err(stub_unused("transfer_leadership"))
    }
    fn insights_for(
        &self,
        _project_id: &str,
        _actor: &str,
        _since: Option<&str>,
        _group_by: &[String],
        _min_sample: u64,
    ) -> Result<JsonValue, WeftonError> {
        Err(stub_unused("insights_for"))
    }
    fn say_agent(
        &self,
        _request: &wefton_feature_ports::messages::SayRequest,
    ) -> Result<JsonValue, WeftonError> {
        Err(stub_unused("say_agent"))
    }
    fn ask_agent(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<JsonValue, WeftonError> {
        Err(stub_unused("ask_agent"))
    }
    fn begin_ask(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<JsonValue, WeftonError> {
        Err(stub_unused("begin_ask"))
    }
    fn wait_run(&self, _run_id: &str, _timeout: Duration) -> Result<JsonValue, WeftonError> {
        Err(stub_unused("wait_run"))
    }
    fn agent_runs(
        &self,
        _agent: Option<&str>,
        _project_id: Option<&str>,
        _finalize: Option<&str>,
        _actor: Option<&str>,
        _force: bool,
        _reason: Option<&str>,
    ) -> Result<Vec<JsonValue>, WeftonError> {
        Err(stub_unused("agent_runs"))
    }
    fn request_status(
        &self,
        _project_id: &str,
        _request_message_id: &str,
    ) -> Result<JsonValue, WeftonError> {
        Err(stub_unused("request_status"))
    }
    fn runner_status(&self, _project_id: &str, _actor: &str) -> Result<JsonValue, WeftonError> {
        Err(stub_unused("runner_status"))
    }
    fn active_worktree_count(&self, _project_id: &str) -> Result<usize, WeftonError> {
        Err(stub_unused("active_worktree_count"))
    }
}

pub fn host_claim_id_for(host_root: &std::path::Path) -> String {
    use sha2::Digest as _;
    let mut hasher = sha2::Sha256::new();
    hasher.update(host_root.to_string_lossy().as_bytes());
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub fn host_pass_count(fixture: &Fixture) -> usize {
    use wefton_state_ports::store::StatePorts;
    fixture
        .state
        .audit()
        .read_since(0, &mut |_| {})
        .expect("F30: read audit")
        .iter()
        .filter(|record| record.action == "maintenance.host_pass")
        .count()
}

pub fn host_failure_count(fixture: &Fixture) -> usize {
    use wefton_state_ports::store::StatePorts;
    fixture
        .state
        .audit()
        .read_since(0, &mut |_| {})
        .expect("F30: read audit")
        .iter()
        .filter(|record| record.action == "maintenance.host_failure")
        .count()
}

pub fn host_failure_reasons(fixture: &Fixture) -> Vec<String> {
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::StatePorts;
    fixture
        .state
        .audit()
        .read_since(0, &mut |_| {})
        .expect("F30: read audit")
        .iter()
        .filter(|record| record.action == "maintenance.host_failure")
        .filter_map(|record| match &record.data {
            JsonValue::Object(data) => match data.get("reason") {
                Some(JsonValue::String(reason)) => Some(reason.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

pub fn assert_outcome_text(
    outcome: &wefton_feature_ports::maintenance::ScheduledMaintenance,
    reason: &str,
    en: &str,
    zh: &str,
    test: &str,
) {
    use wefton_feature_ports::maintenance::ScheduleOutcome;
    let expected = match outcome.outcome {
        ScheduleOutcome::NotDue => "maintenance_not_due",
        ScheduleOutcome::Ran => "maintenance_ran",
        ScheduleOutcome::AlreadyRunning => "maintenance_already_running",
        ScheduleOutcome::HistoryIncomplete => "passHistoryIncomplete",
    };
    assert_eq!(expected, reason, "F30 {test}: reason constant mismatch");
    assert_eq!(
        outcome.outcome.reason(),
        reason,
        "F30 {test}: reason mismatch"
    );
    assert_eq!(outcome.outcome.message_en(), en, "F30 {test}: en mismatch");
    assert!(
        !en.chars().any(|c| c as u32 > 0x7F),
        "F30 {test}: en line carries non-ASCII"
    );
    assert_eq!(
        outcome.outcome.message_zh_tw(),
        zh,
        "F30 {test}: zh-TW mismatch"
    );
    assert!(
        zh.chars().any(|c| c as u32 > 0x7F),
        "F30 {test}: zh-TW line has no CJK text"
    );
}

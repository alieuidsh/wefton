#![cfg(target_os = "linux")]

use crate::harness::msglog::*;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton::maintenance_storage_step::StorageStep;
use wefton_feature_ports::projects::ProjectRecord;
use wefton_foundation::core_error::{JsonNumber, JsonValue as V, WeftonError};
use wefton_maintenance::ops_maintenance::maintenance_coordinator;
use wefton_maintenance::ops_maintenance_steps::{
    MaintenanceRunRequest, MaintenanceStep, StepContext,
};
use wefton_state_ports::audit::AuditPort;
use wefton_state_ports::filesystem::{
    AcquisitionRequest, CredentialFileMetadata, DisposableCopy, EntryStat, FilesystemBoundary,
    FilesystemPort, PinnedEntry,
};
use wefton_state_ports::store::{InsertRecord, StorePort};
use wefton_storage::st_audit_log::{AuditLog, AuditLogOptions, open_audit_log};
use wefton_storage::st_store::{FileStoreOptions, open_file_store, storage_state_ports};

pub const PROJECT: &str = "project_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

pub fn text(value: &str) -> V {
    V::String(value.into())
}

pub fn field<'a>(value: &'a V, key: &str) -> &'a V {
    match value {
        V::Object(map) => &map[key],
        _ => panic!("expected object for {key}"),
    }
}

pub fn u64_field(value: &V, key: &str) -> u64 {
    match field(value, key) {
        V::Number(JsonNumber::Unsigned(n)) => *n,
        V::Number(JsonNumber::Signed(n)) => (*n).max(0) as u64,
        other => panic!("expected u64 for {key}, got {other:?}"),
    }
}

fn rfc3339(now: SystemTime) -> String {
    let millis = now
        .duration_since(UNIX_EPOCH)
        .map_or(0, |span| span.as_millis().min(i64::MAX as u128) as i64);
    let days = millis.div_euclid(86_400_000);
    let rem = millis.rem_euclid(86_400_000);
    let seconds = (rem / 1000) as u64;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        seconds / 3600,
        seconds % 3600 / 60,
        seconds % 60,
        (rem % 1000) as u64,
    )
}

struct MessagesStub;
impl wefton_feature_ports::messages::MessageService for MessagesStub {
    fn tasks(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_feature_ports::messages::TaskSummary>, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn queued_tasks(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_feature_ports::messages::TaskSummary>, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn eligibility(
        &self,
        _project_id: &str,
        _evaluated_bindings: &[String],
        _evaluation_id: &str,
    ) -> Result<wefton_contracts::usage_records::EligibilitySnapshot, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn accept_notice(
        &self,
        _candidate: &wefton_contracts::usage_outcome_records::UsageNoticeCandidate,
    ) -> Result<wefton_contracts::usage_outcome_records::UsageDeliveryReceipt, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn receipt(
        &self,
        _key: &wefton_contracts::usage_outcome_records::UsageNoticeKey,
    ) -> Result<wefton_contracts::usage_outcome_records::UsageDeliveryReceipt, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn escalate_wake(
        &self,
        _intent: &wefton_contracts::usage_outcome_records::WakeEscalationIntent,
    ) -> Result<wefton_contracts::usage_outcome_records::UsageDeliveryReceipt, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn settle(
        &self,
        _task_id: &str,
    ) -> Result<wefton_feature_ports::messages::SettlementResult, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn send(
        &self,
        _input: &wefton_contracts::proto_envelope::EnvelopeInput,
    ) -> Result<wefton_contracts::proto_envelope::Envelope, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn get_task(&self, _task_id: &str) -> Result<V, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn create_task(
        &self,
        _project_id: &str,
        _actor: &str,
        _description: &str,
        _acceptance_criteria: &[String],
        _dependencies: &[String],
        _assignee_agent_id: Option<&str>,
    ) -> Result<V, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn delegate_task(
        &self,
        _task_id: &str,
        _actor: &str,
        _agent_id: &str,
    ) -> Result<V, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn report_task(
        &self,
        _task_id: &str,
        _actor: &str,
        _artifacts: &[V],
        _checks: &[V],
        _summary: Option<&str>,
    ) -> Result<V, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn cancel_task(&self, _task_id: &str, _actor: &str) -> Result<V, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn list_tasks(&self, _project_id: &str) -> Result<Vec<V>, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn inbox(&self, _agent_id: &str, _cursor: u64, _limit: u32) -> Result<V, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn queue(
        &self,
        _agent_id: &str,
        _actor: &str,
        _cursor: u64,
        _limit: u32,
    ) -> Result<V, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn advance_delivery(
        &self,
        _message_id: &str,
        _actor: &str,
        _to: wefton_contracts::proto_vocab::DeliveryState,
        _outcome: Option<&str>,
    ) -> Result<V, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn withdraw_message(
        &self,
        _message_id: &str,
        _actor: &str,
        _reason: &str,
    ) -> Result<V, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn say_agent(
        &self,
        _request: &wefton_feature_ports::messages::SayRequest,
    ) -> Result<V, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn wait_for_events(
        &self,
        _request: &wefton_feature_ports::messages::WaitRequest,
    ) -> Result<V, WeftonError> {
        panic!("unexpected stub service call");
    }
}
struct ModelsStub;
impl wefton_feature_ports::models::ModelService for ModelsStub {
    fn catalog(&self) -> Result<Vec<wefton_feature_ports::models::CatalogEntry>, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn provider_identity(
        &self,
        _provider_id: &str,
    ) -> Result<wefton_feature_ports::models::CatalogEntry, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn route(
        &self,
        _model_id: &str,
    ) -> Result<wefton_feature_ports::models::RoutePolicy, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn cost_policy(&self) -> Result<wefton_feature_ports::models::CostPolicy, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn sync(
        &self,
        _request: &wefton_feature_ports::models::SyncRequest,
    ) -> Result<wefton_feature_ports::models::ModelSyncSummary, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn model_policy(&self, _project_id: Option<&str>) -> Result<V, WeftonError> {
        panic!("unexpected stub service call");
    }
}
struct PluginsStub;
impl wefton_feature_ports::plugins::PluginService for PluginsStub {
    fn manifest_inventory(
        &self,
    ) -> Result<Vec<wefton_feature_ports::plugins::ManifestEntry>, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn approve(
        &self,
        _plugin_id: &str,
    ) -> Result<wefton_feature_ports::plugins::ManifestEntry, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn probe(
        &self,
        _plugin_id: &str,
    ) -> Result<wefton_feature_ports::plugins::ProbeReport, WeftonError> {
        panic!("unexpected stub service call");
    }
}
struct ImagesStub;
impl wefton_feature_ports::images::ImageService for ImagesStub {
    fn verify_candidate(
        &self,
        _candidate_id: &str,
    ) -> Result<wefton_feature_ports::images::CandidateVerification, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn project_environment(
        &self,
        _project_id: &str,
    ) -> Result<wefton_feature_ports::images::ProjectEnvironment, WeftonError> {
        panic!("unexpected stub service call");
    }
}
struct UsageStub;
impl wefton_feature_ports::usage::UsageService for UsageStub {
    fn notice_body(
        &self,
        _candidate: &wefton_contracts::usage_outcome_records::UsageNoticeCandidate,
    ) -> Result<wefton_feature_ports::usage::NoticeBody, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn check(
        &self,
        _request: &wefton_contracts::usage_check_records::CheckRequest,
        _now: std::time::SystemTime,
    ) -> Result<wefton_contracts::usage_check_records::UsageCheckResult, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn collect_for_verification(
        &self,
        _runtimes: &[String],
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
    ) -> Result<wefton_feature_ports::usage::VerificationUsageResult, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn quota_before_turn(
        &self,
        _project_id: &str,
        _actor: &str,
        _pool: &wefton_contracts::model_ids::SeatPool,
        _ignore_quota: bool,
        _now: std::time::SystemTime,
    ) -> Result<Option<wefton_feature_ports::usage::QuotaHold>, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn budget_status(&self, _project_id: &str, _actor: &str) -> Result<V, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn usage_status(&self, _project_id: &str, _actor: &str) -> Result<V, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn admit_turn(
        &self,
        _request: &wefton_feature_ports::usage::TurnReservationRequest,
        _actor: &str,
        _pool: &wefton_contracts::model_ids::SeatPool,
        _ignore_quota: bool,
        _token: &wefton_feature_ports::usage::AdmissionToken,
        _lock: &wefton_state_ports::store::project_lock::ProjectLock,
    ) -> Result<wefton_feature_ports::usage::PreTurnAdmission, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn refund_start_failure(
        &self,
        _request: &wefton_feature_ports::usage::TurnReservationRequest,
        _reservation_id: &str,
    ) -> Result<bool, WeftonError> {
        panic!("unexpected stub service call");
    }
}
struct ProcessStub;
impl wefton_execution_ports::process::ProcessPort for ProcessStub {
    fn wait_exit(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<Option<wefton_execution_ports::process::ChildExit>, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn spawn_detached(
        &self,
        _request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn spawn(
        &self,
        _request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<wefton_execution_ports::process::ChildHandle, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn check_fresh_identity(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn sample_activity(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn close_tree(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
        panic!("unexpected stub service call");
    }
}
struct ProbeStub;
impl wefton_execution_ports::process::LocalProbePort for ProbeStub {
    fn probe_local_executable(
        &self,
        _request: &wefton_execution_ports::process::LocalProbeRequest,
    ) -> Result<wefton_execution_ports::process::LocalProbeResult, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn is_pid_alive(&self, _pid: u32) -> Result<bool, WeftonError> {
        panic!("unexpected stub service call");
    }
}
struct AgentsStub {
    rows: Vec<V>,
    fail_lookup: std::sync::atomic::AtomicBool,
}
impl wefton_feature_ports::agents::AgentService for AgentsStub {
    fn roster(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_feature_ports::agents::AgentRosterEntry>, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn current_leader(&self, _project_id: &str) -> Result<Option<String>, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn admitted_work(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_feature_ports::agents::AdmittedWorkSummary>, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn bindings(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_contracts::usage_records::UsageBinding>, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn capabilities(
        &self,
        _runtime_id: &str,
    ) -> Result<Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn wait_agent_lock(
        &self,
        _request: &wefton_feature_ports::agents::AgentLockRequest,
        _wait: Duration,
    ) -> Result<Box<dyn wefton_feature_ports::agents::AgentLockHandle>, WeftonError> {
        Ok(Box::new(HeldLock))
    }
    fn get_agent(&self, _agent_id: &str) -> Result<V, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn resolve_agent_id(
        &self,
        _reference: &str,
        _project_id: Option<&str>,
    ) -> Result<String, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn list_agent_rows(
        &self,
        _project_id: &str,
        _status: Option<&str>,
        _role: Option<&str>,
        _all: bool,
    ) -> Result<Vec<V>, WeftonError> {
        if self.fail_lookup.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(WeftonError {
                code: wefton_foundation::core_error::ErrorCode::Unsupported,
                message: "agent rows unavailable".into(),
                details: BTreeMap::from([("reason".into(), text("agent_rows_unavailable"))]),
            });
        }
        Ok(self
            .rows
            .iter()
            .filter(|row| {
                matches!(row, V::Object(row) if row.get("projectId") == Some(&text(_project_id)))
            })
            .cloned()
            .collect())
    }
    fn spawn_agent(
        &self,
        _request: &wefton_feature_ports::agents::SpawnRequest,
    ) -> Result<V, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn retire_agent(
        &self,
        _request: &wefton_feature_ports::agents::RetireRequest,
    ) -> Result<Vec<V>, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn get_agent_refs(&self, _agent_id: &str) -> Result<Vec<V>, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn inspect_agent(&self, _agent_id: &str, _limit: u32) -> Result<V, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn leader_status(&self, _project_id: &str) -> Result<V, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn transfer_leadership(
        &self,
        _project_id: &str,
        _actor: &str,
        _target_agent_id: &str,
        _expected_epoch: u64,
    ) -> Result<V, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn insights_for(
        &self,
        _project_id: &str,
        _actor: &str,
        _since: Option<&str>,
        _group_by: &[String],
        _min_sample: u64,
    ) -> Result<V, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn say_agent(
        &self,
        _request: &wefton_feature_ports::messages::SayRequest,
    ) -> Result<V, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn ask_agent(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<V, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn begin_ask(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<V, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn wait_run(&self, _run_id: &str, _timeout: Duration) -> Result<V, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn agent_runs(
        &self,
        _agent: Option<&str>,
        _project_id: Option<&str>,
        _finalize: Option<&str>,
        _actor: Option<&str>,
        _force: bool,
        _reason: Option<&str>,
    ) -> Result<Vec<V>, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn request_status(
        &self,
        _project_id: &str,
        _request_message_id: &str,
    ) -> Result<V, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn runner_status(&self, _project_id: &str, _actor: &str) -> Result<V, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn active_worktree_count(&self, _project_id: &str) -> Result<usize, WeftonError> {
        panic!("unexpected stub service call");
    }
}

struct ProjectsStub {
    limits: V,
    extra: BTreeMap<String, V>,
}
impl wefton_feature_ports::projects::ProjectService for ProjectsStub {
    fn projects(&self) -> Result<Vec<ProjectRecord>, WeftonError> {
        let mut ids = vec![PROJECT.to_string()];
        ids.extend(self.extra.keys().cloned());
        ids.sort();
        Ok(ids
            .into_iter()
            .map(|id| ProjectRecord {
                id: id.clone(),
                name: "dg-store".into(),
                repo: None,
                policy: V::Null,
                created_at: UNIX_EPOCH,
            })
            .collect())
    }
    fn worktrees(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_feature_ports::projects::WorktreeRecord>, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn select_environment(
        &self,
        _project_id: &str,
    ) -> Result<wefton_feature_ports::projects::EnvironmentSelection, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn set_sandbox(
        &self,
        _request: &wefton_feature_ports::projects::SandboxSetRequest,
        _mutate: Option<&mut wefton_feature_ports::projects::SandboxMutation>,
    ) -> Result<wefton_feature_ports::projects::ProjectSandbox, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn active_worktree_count(&self, _project_id: &str) -> Result<usize, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn open_project(
        &self,
        _name: &str,
        _repo: Option<&str>,
        _policy: Option<V>,
        _actor: &str,
    ) -> Result<ProjectRecord, WeftonError> {
        panic!("unexpected stub service call");
    }
    fn get_project(&self, project_id: &str) -> Result<ProjectRecord, WeftonError> {
        Ok(ProjectRecord {
            id: project_id.into(),
            name: "dg-store".into(),
            repo: None,
            policy: V::Null,
            created_at: UNIX_EPOCH,
        })
    }
    fn effective_project_limits(&self, project_id: &str) -> Result<V, WeftonError> {
        Ok(self
            .extra
            .get(project_id)
            .cloned()
            .unwrap_or_else(|| self.limits.clone()))
    }
}

struct ClockStub;
impl wefton_execution_ports::clock::ClockPort for ClockStub {
    fn now(&self) -> std::time::SystemTime {
        panic!("unexpected stub service call");
    }
    fn sleep(&self, _ms: u64) {
        panic!("unexpected stub service call");
    }
    fn reconcile_clock(
        &self,
        _clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        panic!("unexpected stub service call");
    }
}

struct ReadableDirFs(wefton_host_state::fs_boundary::HostFilesystemAdapter);
impl FilesystemPort for ReadableDirFs {
    fn credential_file_metadata(&self, path: &Path) -> Result<CredentialFileMetadata, WeftonError> {
        self.0.credential_file_metadata(path)
    }
    fn entry_stat(&self, path: &Path) -> Result<EntryStat, WeftonError> {
        self.0.entry_stat(path)
    }
    fn bound_data_root(&self) -> Result<PathBuf, WeftonError> {
        self.0.bound_data_root()
    }
    fn real_path(&self, path: &Path) -> Result<PathBuf, WeftonError> {
        self.0.real_path(path)
    }
    fn probe_path(&self, path: &Path) -> Result<Option<(PathBuf, bool)>, WeftonError> {
        self.0.probe_path(path)
    }
    fn readable_dir(&self, path: &Path) -> Result<bool, WeftonError> {
        Ok(std::fs::read_dir(path).is_ok())
    }
    fn checked_path(
        &self,
        path: &Path,
        allow_missing: bool,
    ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        self.0.checked_path(path, allow_missing)
    }
    fn acquire(
        &self,
        request: &AcquisitionRequest,
    ) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
        self.0.acquire(request)
    }
    fn allocate_disposable_copy(
        &self,
        source: &AcquisitionRequest,
        cwd: &Path,
        parent: &Path,
    ) -> Result<DisposableCopy, WeftonError> {
        self.0.allocate_disposable_copy(source, cwd, parent)
    }
    fn disk_space(&self, path: &Path) -> Result<(u64, u64), WeftonError> {
        self.0.disk_space(path)
    }
}

pub struct Fixture {
    pub dir: PathBuf,
    state: Arc<wefton_storage::st_store::StorageStatePorts>,
    audit: AuditLog,
    agents: Arc<AgentsStub>,
    projects: Arc<ProjectsStub>,
    _temp: tempfile::TempDir,
}

impl Fixture {
    pub fn new(limits: V, agent_rows: Vec<V>) -> Self {
        let temp = tempfile::Builder::new()
            .prefix("dg-store-data 空间-")
            .tempdir()
            .unwrap();
        let dir = temp.path().canonicalize().unwrap();
        std::fs::create_dir_all(dir.join("locks")).unwrap();
        std::fs::create_dir_all(dir.join("projects").join(PROJECT).join("locks")).unwrap();
        let root_store = open_file_store(FileStoreOptions {
            dir: dir.clone(),
            lock_timeout: Duration::from_secs(2),
            max_cache_bytes: 0,
        });
        root_store
            .insert(
                "projects",
                &InsertRecord {
                    id: PROJECT.into(),
                    fields: BTreeMap::from([
                        ("name".into(), text("dg-store")),
                        ("createdAt".into(), text("2026-01-01T00:00:00.000Z")),
                    ]),
                },
            )
            .unwrap();
        let audit = open_audit_log(AuditLogOptions {
            file: dir.join("audit.log"),
            lock_timeout: Duration::from_secs(2),
            max_segment_bytes: 4096,
        });
        let fs =
            ReadableDirFs(wefton_host_state::fs_boundary::host_filesystem_adapter(&dir).unwrap());
        let creds = wefton_host_state::signin_store::host_credential_store(&dir, vec![]).unwrap();
        let state = Arc::new(storage_state_ports(
            root_store,
            audit,
            Box::new(fs),
            Box::new(creds),
        ));
        let audit = open_audit_log(AuditLogOptions {
            file: dir.join("audit.log"),
            lock_timeout: Duration::from_secs(2),
            max_segment_bytes: 4096,
        });
        Self {
            dir,
            state,
            audit,
            agents: Arc::new(AgentsStub {
                rows: agent_rows,
                fail_lookup: std::sync::atomic::AtomicBool::new(false),
            }),
            projects: Arc::new(ProjectsStub {
                limits,
                extra: BTreeMap::new(),
            }),
            _temp: temp,
        }
    }

    fn with_projects(mut self, extra: Vec<(String, V)>) -> Self {
        let projects = Arc::try_unwrap(self.projects).unwrap_or_else(|kept| ProjectsStub {
            limits: kept.limits.clone(),
            extra: kept.extra.clone(),
        });
        self.projects = Arc::new(ProjectsStub {
            limits: projects.limits,
            extra: extra.into_iter().collect(),
        });
        self
    }

    pub fn project_store(&self) -> impl StorePort {
        open_file_store(FileStoreOptions {
            dir: self.dir.join("projects").join(PROJECT),
            lock_timeout: Duration::from_secs(2),
            max_cache_bytes: 0,
        })
    }

    pub fn run(
        &self,
        project: Option<&str>,
        now: SystemTime,
    ) -> wefton_maintenance::ops_maintenance_steps::StepOutcome {
        let coordinator = maintenance_coordinator(
            self.state.clone(),
            Arc::new(ProcessStub),
            self.agents.clone(),
            (
                Arc::new(PluginsStub),
                Arc::new(ModelsStub),
                Arc::new(ProbeStub),
                Arc::new(MessagesStub),
            ),
            self.projects.clone(),
            Arc::new(ImagesStub),
            Arc::new(UsageStub),
            Arc::new(ClockStub),
        );
        let request = MaintenanceRunRequest {
            data_dir: self.dir.clone(),
            project_id: project.map(str::to_string),
            actor: "human:test".into(),
            apply_models: false,
            dry_run: false,
            kinds: Vec::new(),
            agent_ids: None,
            force: false,
            only: Vec::new(),
            now,
        };
        let ctx = StepContext {
            coordinator: &coordinator,
            engine: None,
            request: &request,
        };
        StorageStep.run(&ctx)
    }
}

pub fn retention_limits(pairs: &[(&str, V)]) -> V {
    let mut inner: BTreeMap<String, V> = [
        ("run_log_days", days(14)),
        ("temp_days", days(7)),
        ("reports_days", days(90)),
        ("reports_max_mb", days(200)),
        ("review_copies_retained_days", days(14)),
        ("review_copies_retained_max_mb", days(2048)),
    ]
    .into_iter()
    .map(|(key, value)| (key.to_string(), value))
    .collect();
    for (key, value) in pairs {
        inner.insert(key.to_string(), value.clone());
    }
    V::Object(
        [("retention".into(), V::Object(inner))]
            .into_iter()
            .collect(),
    )
}

pub fn days(n: i64) -> V {
    V::Number(JsonNumber::Signed(n))
}

fn append_event(audit: &AuditLog, padding: usize) {
    let data = if padding == 0 {
        V::Null
    } else {
        V::Object([("padding".into(), text(&"x".repeat(padding)))].into())
    };
    let event = wefton_state_ports::audit::sanitize_audit_event(
        "human:test",
        "test",
        &V::Null,
        &V::Null,
        &data,
        &wefton_foundation::redact::held_value_registry(),
    )
    .unwrap();
    audit.append(&event, &mut |_| {}).unwrap();
}

#[test]
fn dg_msglog_a1_archive_before_prune_and_wal_checkpoint() {
    let now = SystemTime::now();
    let old = rfc3339(now - Duration::from_secs(30 * 3600));
    let fresh = rfc3339(now - Duration::from_secs(3600));
    let limits = retention_limits(&[("run_log_days", days(30)), ("temp_days", days(7))]);
    let fixture = Fixture::new(limits, vec![]);
    let store = fixture.project_store();

    for (id, state, settled) in [
        ("old-ack", "ACKNOWLEDGED", "acknowledged_at"),
        ("old-failed", "FAILED", "failed_at"),
        ("old-withdrawn", "WITHDRAWN", "withdrawn_at"),
    ] {
        insert(
            &store,
            "messages",
            id,
            vec![
                ("delivery_state", text(state)),
                (settled, text(&old)),
                ("queued_at", text(&old)),
            ],
        );
    }
    insert(
        &store,
        "messages",
        "fresh-ack",
        vec![
            ("delivery_state", text("ACKNOWLEDGED")),
            ("acknowledged_at", text(&fresh)),
            ("queued_at", text(&fresh)),
        ],
    );
    insert(
        &store,
        "messages",
        "queued",
        vec![
            ("delivery_state", text("QUEUED")),
            ("queued_at", text(&old)),
        ],
    );
    insert(
        &store,
        "messages",
        "referenced",
        vec![
            ("delivery_state", text("ACKNOWLEDGED")),
            ("acknowledged_at", text(&old)),
            ("queued_at", text(&old)),
        ],
    );
    insert(
        &store,
        "tasks",
        "open-task",
        vec![
            ("state", text("PENDING")),
            ("updatedAt", text(&old)),
            (
                "directiveSource",
                V::Object([("messageId".into(), text("referenced"))].into()),
            ),
        ],
    );
    append_event(&fixture.audit, 0);
    let outcome = fixture.run(Some(PROJECT), now);
    assert!(outcome.ok, "{:?}", outcome.fields);
    let archive = field(&outcome.fields["project_records"], "messages_archive");
    assert_eq!(u64_field(archive, "moved"), 3, "{archive:?}");
    assert_eq!(u64_field(archive, "pruned"), 0, "{archive:?}");
    assert_eq!(u64_field(archive, "skipped"), 0, "{archive:?}");
    let live: Vec<String> = store
        .list("messages", &|_| true)
        .unwrap()
        .into_iter()
        .map(|record| record.id)
        .collect();
    assert_eq!(live.len(), 3, "{live:?}");
    assert!(store.get("messages", "old-ack").unwrap().is_some());
    assert!(store.get("messages", "referenced").unwrap().is_some());
    assert_eq!(field(&outcome.fields["compact"], "busy"), &V::Bool(false));
    let wal = format!(
        "{}-wal",
        fixture
            .dir
            .join("projects")
            .join(PROJECT)
            .join("wefton.db")
            .display()
    );
    let wal_len = std::fs::metadata(&wal).map(|meta| meta.len()).unwrap_or(0);
    assert_eq!(wal_len, 0);
    let second = fixture.run(Some(PROJECT), now);
    assert!(second.ok, "{:?}", second.fields);
    let again = field(&second.fields["project_records"], "messages_archive");
    assert_eq!(u64_field(again, "moved"), 0, "{again:?}");
    assert_eq!(u64_field(again, "pruned"), 0, "{again:?}");
    assert_eq!(u64_field(again, "skipped"), 0, "{again:?}");
}

#[test]
fn dg_msglog_fix3_archive_window_beats_live_prune() {
    let now = SystemTime::now();
    let ten_days = rfc3339(now - Duration::from_secs(10 * 86400));
    let fresh = rfc3339(now - Duration::from_secs(3600));
    let limits = retention_limits(&[
        ("run_log_days", days(30)),
        ("temp_days", days(7)),
        ("message_archive_hours", days(720)),
        ("messages_days", days(7)),
    ]);
    let fixture = Fixture::new(limits, vec![]);
    let store = fixture.project_store();

    insert(
        &store,
        "messages",
        "ten-day",
        vec![
            ("delivery_state", text("ACKNOWLEDGED")),
            ("acknowledged_at", text(&ten_days)),
            ("queued_at", text(&ten_days)),
        ],
    );
    insert(
        &store,
        "messages",
        "fresh-ack",
        vec![
            ("delivery_state", text("ACKNOWLEDGED")),
            ("acknowledged_at", text(&fresh)),
            ("queued_at", text(&fresh)),
        ],
    );
    let outcome = fixture.run(Some(PROJECT), now);
    assert!(outcome.ok, "{:?}", outcome.fields);
    let archive = field(&outcome.fields["project_records"], "messages_archive");
    assert_eq!(u64_field(archive, "moved"), 0, "{archive:?}");
    let records = field(&outcome.fields["project_records"], "records");
    let messages = field(records, "messages");
    assert_eq!(u64_field(messages, "pruned"), 0, "{records:?}");
    let live: Vec<String> = store
        .list("messages", &|_| true)
        .unwrap()
        .into_iter()
        .map(|record| record.id)
        .collect();
    assert!(live.contains(&"ten-day".to_string()), "{live:?}");
    assert!(live.contains(&"fresh-ack".to_string()), "{live:?}");
}

#[test]
fn dg_msglog_fix3_failed_archive_keeps_live_messages() {
    let now = SystemTime::now();

    let old = rfc3339(now - Duration::from_secs(10 * 86400));
    let fixture = Fixture::new(
        retention_limits(&[("run_log_days", days(30)), ("temp_days", days(7))]),
        vec![],
    );
    let store = fixture.project_store();

    for id in ["old-terminal", "other-terminal"] {
        insert(
            &store,
            "messages",
            id,
            vec![
                ("delivery_state", text("ACKNOWLEDGED")),
                ("acknowledged_at", text(&old)),
                ("queued_at", text(&old)),
            ],
        );
    }

    {
        let db = rusqlite::Connection::open(
            fixture.dir.join("projects").join(PROJECT).join("wefton.db"),
        )
        .unwrap();
        db.execute(
            "INSERT INTO pending_sources(collection,record_id,batch_key,obligation_key) VALUES('messages-archive','old-terminal','b','o')",
            [],
        )
        .unwrap();
    }
    let outcome = fixture.run(Some(PROJECT), now);

    let archive = field(&outcome.fields["project_records"], "messages_archive");
    assert!(
        matches!(field(archive, "code"), V::String(_)),
        "{archive:?}"
    );
    assert_eq!(
        field(archive, "reason"),
        &V::String("audit_predecessor_pending".into()),
        "{archive:?}"
    );
    assert!(store.get("messages", "old-terminal").unwrap().is_some());
    assert!(store.get("messages", "other-terminal").unwrap().is_some());
}

#[test]
fn dg_msglog_fix3_eligible_archived_then_gone_live() {
    let now = SystemTime::now();
    let old = rfc3339(now - Duration::from_secs(30 * 3600));
    let fixture = Fixture::new(
        retention_limits(&[("run_log_days", days(30)), ("temp_days", days(7))]),
        vec![],
    );
    let store = fixture.project_store();

    insert(
        &store,
        "messages",
        "eligible",
        vec![
            ("delivery_state", text("WITHDRAWN")),
            ("withdrawn_at", text(&old)),
            ("queued_at", text(&old)),
        ],
    );
    let outcome = fixture.run(Some(PROJECT), now);
    assert!(outcome.ok, "{:?}", outcome.fields);
    let archive = field(&outcome.fields["project_records"], "messages_archive");
    assert_eq!(u64_field(archive, "moved"), 1, "{archive:?}");
    let live: Vec<String> = store
        .list("messages", &|_| true)
        .unwrap()
        .into_iter()
        .map(|record| record.id)
        .collect();
    assert!(!live.contains(&"eligible".to_string()), "{live:?}");
    let archived: Vec<String> = store
        .list("messages-archive", &|_| true)
        .unwrap()
        .into_iter()
        .map(|record| record.id)
        .collect();
    assert!(archived.contains(&"eligible".to_string()), "{archived:?}");
}

#[test]
fn soak_storage_step_prunes_sealed_audit_segments() {
    let now = SystemTime::now();
    let limits = retention_limits(&[("audit_max_total_mb", days(0))]);
    let fixture = Fixture::new(limits, vec![]);
    for _ in 0..8 {
        append_event(&fixture.audit, 2000);
    }
    let segments_dir = fixture.dir.join("audit-segments");
    let sealed = std::fs::read_dir(&segments_dir)
        .map(|entries| entries.count())
        .unwrap_or(0);
    assert!(sealed > 0, "rotation must seal segments before the prune");
    let outcome = fixture.run(Some(PROJECT), now);
    assert!(outcome.ok, "{:?}", outcome.fields);
    let audit = outcome
        .fields
        .get("audit_segments")
        .expect("storage step reports audit_segments");
    assert_eq!(u64_field(audit, "pruned"), sealed as u64, "{audit:?}");
    assert!(
        matches!(field(audit, "sizeEvictedWithinAgeLimit"), V::Array(names) if names.len() == sealed)
    );
    let left = std::fs::read_dir(&segments_dir)
        .map(|entries| entries.count())
        .unwrap_or(0);
    assert_eq!(left, 0, "{audit:?}");
}

/// A check evidence row recording `log` as the output of `check`: the sweep
/// only removes verify logs a run record names.
pub fn record_check_log(fixture: &Fixture, task: &str, check: &str, log: &Path) {
    insert(
        &fixture.project_store(),
        "tasks",
        task,
        vec![(
            "checks",
            V::Array(vec![V::Object(
                [
                    ("name".to_string(), text(check)),
                    ("logPath".to_string(), text(log.to_str().unwrap())),
                    ("logSha256".to_string(), text("0".repeat(64).as_str())),
                ]
                .into_iter()
                .collect(),
            )]),
        )],
    );
}

#[test]
fn soak_storage_step_sweeps_stale_tmp_and_verify_logs() {
    let now = SystemTime::now();
    let limits = retention_limits(&[("run_log_days", days(14)), ("temp_days", days(7))]);
    let fixture = Fixture::new(limits, vec![]);
    // Only names wefton itself makes are ever deleted.
    let stale_tmp = fixture.dir.join("tmp/wefton-integrate-crash-left-over");
    std::fs::create_dir_all(&stale_tmp).unwrap();
    std::fs::write(stale_tmp.join("shell.img"), b"leftover").unwrap();
    let stale_log = fixture.dir.join("logs/verify/check-1.log");
    std::fs::create_dir_all(stale_log.parent().unwrap()).unwrap();
    std::fs::write(&stale_log, b"old check output").unwrap();
    record_check_log(&fixture, "task-1", "check-1", &stale_log);
    let outcome = fixture.run(Some(PROJECT), now);
    assert!(outcome.ok, "{:?}", outcome.fields);
    assert!(stale_tmp.exists() && stale_log.exists());
    let later = now + Duration::from_secs(30 * 86400);
    let outcome = fixture.run(Some(PROJECT), later);
    assert!(outcome.ok, "{:?}", outcome.fields);
    let files = outcome
        .fields
        .get("files")
        .expect("storage step reports files");
    assert_eq!(u64_field(files, "removed"), 2, "{files:?}");
    assert!(!stale_tmp.exists() && !stale_log.exists());
}

#[test]
fn soak_storage_step_sweep_keeps_foreign_names() {
    let now = SystemTime::now();
    let limits = retention_limits(&[("run_log_days", days(14)), ("temp_days", days(7))]);
    let fixture = Fixture::new(limits, vec![]);
    // Unknown names stay whatever their age: the sweep only removes what
    // wefton itself made.
    let foreign_dir = fixture.dir.join("tmp/crash-left-over");
    std::fs::create_dir_all(&foreign_dir).unwrap();
    std::fs::write(foreign_dir.join("shell.img"), b"not ours").unwrap();
    let foreign_file = fixture.dir.join("tmp/stray.txt");
    std::fs::create_dir_all(fixture.dir.join("tmp")).unwrap();
    std::fs::write(&foreign_file, b"not ours").unwrap();
    let foreign_log = fixture.dir.join("logs/verify/notes.txt");
    std::fs::create_dir_all(foreign_log.parent().unwrap()).unwrap();
    std::fs::write(&foreign_log, b"not ours").unwrap();
    // A stale wefton-made entry goes, proving the sweep ran.
    let stale_tmp = fixture.dir.join("tmp/checkimage-stale");
    std::fs::create_dir_all(&stale_tmp).unwrap();
    let later = now + Duration::from_secs(30 * 86400);
    let outcome = fixture.run(Some(PROJECT), later);
    assert!(outcome.ok, "{:?}", outcome.fields);
    let files = outcome
        .fields
        .get("files")
        .expect("storage step reports files");
    assert_eq!(u64_field(files, "removed"), 1, "{files:?}");
    assert!(!stale_tmp.exists());
    assert!(foreign_dir.exists() && foreign_file.exists() && foreign_log.exists());
    assert!(foreign_dir.join("shell.img").exists());
}

#[cfg(unix)]
fn symlink_or_skip(target: &Path, link: &Path) {
    if std::os::unix::fs::symlink(target, link).is_err() {
        eprintln!("SKIP: cannot create symlinks on this filesystem");
    }
}

#[test]
fn soak_storage_step_sweep_leaves_a_linked_tmp_root() {
    let now = SystemTime::now();
    let limits = retention_limits(&[("run_log_days", days(14)), ("temp_days", days(7))]);
    let fixture = Fixture::new(limits, vec![]);
    let outside = tempfile::Builder::new()
        .prefix("soak-outside-")
        .tempdir()
        .unwrap();
    let precious = outside.path().join("precious.txt");
    std::fs::write(&precious, b"do not touch").unwrap();
    let tmp = fixture.dir.join("tmp");
    if tmp.exists() {
        std::fs::remove_dir_all(&tmp).unwrap();
    }
    symlink_or_skip(outside.path(), &tmp);
    if !tmp.is_symlink() {
        return;
    }
    let later = now + Duration::from_secs(30 * 86400);
    let outcome = fixture.run(Some(PROJECT), later);
    let files = outcome
        .fields
        .get("files")
        .expect("storage step reports files");
    // Nothing below a link is deleted, and one sentence says so.
    assert_eq!(u64_field(files, "removed"), 0, "{files:?}");
    let skipped = field(files, "skipped");
    assert!(
        matches!(skipped, V::String(note) if note.contains("tmp is a symlink")),
        "{files:?}"
    );
    assert!(precious.exists());
    assert!(std::fs::read(&precious).unwrap() == b"do not touch");
    assert!(tmp.is_symlink());
}

#[test]
fn soak_storage_step_sweep_leaves_a_linked_verify_root() {
    let now = SystemTime::now();
    let limits = retention_limits(&[("run_log_days", days(14)), ("temp_days", days(7))]);
    let fixture = Fixture::new(limits, vec![]);
    let outside = tempfile::Builder::new()
        .prefix("soak-outside-")
        .tempdir()
        .unwrap();
    let precious = outside.path().join("precious.log");
    std::fs::write(&precious, b"do not touch").unwrap();
    let verify = fixture.dir.join("logs").join("verify");
    if verify.exists() {
        std::fs::remove_dir_all(&verify).unwrap();
    } else if let Some(parent) = verify.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    symlink_or_skip(outside.path(), &verify);
    if !verify.is_symlink() {
        return;
    }
    let later = now + Duration::from_secs(30 * 86400);
    let outcome = fixture.run(Some(PROJECT), later);
    let files = outcome
        .fields
        .get("files")
        .expect("storage step reports files");
    assert_eq!(u64_field(files, "removed"), 0, "{files:?}");
    let skipped = field(files, "skipped");
    assert!(
        matches!(skipped, V::String(note) if note.contains("logs/verify is a symlink")),
        "{files:?}"
    );
    assert!(precious.exists());
    assert!(verify.is_symlink());
}

#[test]
fn soak_storage_step_sweep_never_follows_a_link_inside() {
    let now = SystemTime::now();
    let limits = retention_limits(&[("run_log_days", days(14)), ("temp_days", days(7))]);
    let fixture = Fixture::new(limits, vec![]);
    let outside = tempfile::Builder::new()
        .prefix("soak-outside-")
        .tempdir()
        .unwrap();
    let precious = outside.path().join("precious.txt");
    std::fs::write(&precious, b"do not touch").unwrap();
    let tmp = fixture.dir.join("tmp");
    std::fs::create_dir_all(&tmp).unwrap();
    let link = tmp.join("wefton-integrate-evil");
    symlink_or_skip(outside.path(), &link);
    if !link.is_symlink() {
        return;
    }
    let later = now + Duration::from_secs(30 * 86400);
    let outcome = fixture.run(Some(PROJECT), later);
    assert!(outcome.ok, "{:?}", outcome.fields);
    let files = outcome
        .fields
        .get("files")
        .expect("storage step reports files");
    // The link itself stays, and nothing outside changed.
    assert!(link.is_symlink());
    assert!(precious.exists());
    assert!(std::fs::read(&precious).unwrap() == b"do not touch");
    assert_eq!(u64_field(files, "removed"), 0, "{files:?}");
}

#[test]
fn soak_storage_step_sweep_stops_when_the_folder_is_swapped() {
    let now = SystemTime::now();
    let limits = retention_limits(&[("run_log_days", days(14)), ("temp_days", days(7))]);
    let fixture = Fixture::new(limits, vec![]);
    let outside = tempfile::Builder::new()
        .prefix("soak-outside-")
        .tempdir()
        .unwrap();
    let precious = outside.path().join("precious.txt");
    std::fs::write(&precious, b"do not touch").unwrap();
    // Enough stale entries that a swap mid-sweep lands while it runs.
    let tmp = fixture.dir.join("tmp");
    std::fs::create_dir_all(&tmp).unwrap();
    for index in 0..400 {
        std::fs::create_dir_all(tmp.join(format!("wefton-owed-stale-{index}"))).unwrap();
    }
    let dir = fixture.dir.clone();
    let swapper = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        let moved = dir.with_extension("moved");
        let _ = std::fs::rename(&dir, &moved);
        std::fs::create_dir_all(dir.join("tmp")).unwrap();
        std::fs::write(
            dir.join("tmp").join("wefton-owed-newdir-keep"),
            b"new folder",
        )
        .unwrap();
    });
    let later = now + Duration::from_secs(30 * 86400);
    let outcome = fixture.run(Some(PROJECT), later);
    let _ = swapper.join();
    // Whatever the interleave, nothing outside changed and the new
    // folder's entries were never judged.
    assert!(precious.exists());
    assert!(std::fs::read(&precious).unwrap() == b"do not touch");
    assert!(fixture.dir.join("tmp/wefton-owed-newdir-keep").exists());
    // The pin may already be gone when the sweep starts: then there is no
    // files part at all, which is still the safe answer.
    if let Some(files) = outcome.fields.get("files") {
        eprintln!("swapped sweep: {files:?}");
    }
    // Restore the fixture folder so the TempDir drop stays clean.
    let moved = fixture.dir.with_extension("moved");
    if moved.exists() {
        let _ = std::fs::remove_dir_all(&fixture.dir);
        let _ = std::fs::rename(&moved, &fixture.dir);
    }
}

const LONG_PROJECT: &str = "project_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

#[test]
fn soak_storage_step_judges_each_project_by_its_own_window() {
    // One project's limits must never delete another project's rows.
    // Global data answers to the widest limit of all projects.
    let now = SystemTime::now();
    let now_ms = now.duration_since(UNIX_EPOCH).unwrap().as_millis();
    let days_ago_ms = |days: u128| now_ms - days * 86_400_000;
    let short = retention_limits(&[("run_log_days", days(14))]);
    let long = retention_limits(&[("run_log_days", days(30))]);
    let fixture = Fixture::new(short, vec![]).with_projects(vec![(LONG_PROJECT.to_string(), long)]);
    let dir = fixture.dir.join("dispatcher");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("telemetry.jsonl"),
        format!(
            "{{\"attempt_id\":\"short-old\",\"project_id\":\"{PROJECT}\",\"recorded_at_ms\":{old20}}}\n\
             {{\"attempt_id\":\"short-fresh\",\"project_id\":\"{PROJECT}\",\"recorded_at_ms\":{now_ms}}}\n\
             {{\"attempt_id\":\"long-kept\",\"project_id\":\"{LONG_PROJECT}\",\"recorded_at_ms\":{old20}}}\n\
             {{\"attempt_id\":\"long-ancient\",\"project_id\":\"{LONG_PROJECT}\",\"recorded_at_ms\":{old40}}}\n\
             {{\"attempt_id\":\"unstamped\",\"project_id\":\"{PROJECT}\"}}\n",
            old20 = days_ago_ms(20),
            old40 = days_ago_ms(40),
        ),
    )
    .unwrap();
    // Maintenance for the short-window project: the long project's 20-day
    // row is inside its own 30-day window and must survive.
    let outcome = fixture.run(Some(PROJECT), now);
    assert!(outcome.ok, "{:?}", outcome.fields);
    let telemetry = std::fs::read_to_string(dir.join("telemetry.jsonl")).unwrap();
    assert!(telemetry.contains("short-fresh"), "{telemetry:?}");
    assert!(telemetry.contains("long-kept"), "{telemetry:?}");
    assert!(telemetry.contains("unstamped"), "{telemetry:?}");
    assert!(!telemetry.contains("short-old"), "{telemetry:?}");
    assert!(!telemetry.contains("long-ancient"), "{telemetry:?}");
    // The folded-away rows survive as lifetime counters, not as silence.
    let summary = std::fs::read_to_string(dir.join("telemetry-summary.json")).unwrap();
    assert!(summary.contains("\"attempts\":2"), "{summary:?}");
}

#[test]
fn soak_runner_timer_leaves_storage_to_manual_maintenance() {
    let names: Vec<&str> = wefton::runner_command::scheduled_steps()
        .iter()
        .map(|step| step.name())
        .collect();
    assert!(names.contains(&"prune"), "{names:?}");
    assert!(!names.contains(&"storage"), "{names:?}");
}

#[test]
fn soak_storage_step_bounds_index_generations_without_a_typed_prune() {
    // Generations keep the present one and the one before per lane
    // (code-index `prune_keeps_live_previous_grace_and_leased_generations`);
    // the manual storage step runs that bound.
    let now = SystemTime::now();
    let limits = retention_limits(&[]);
    let fixture = Fixture::new(limits, vec![]);
    let index = fixture.dir.join("index");
    std::fs::create_dir_all(index.join("empty-repo")).unwrap();
    // Junk below index/ is never an index repository: it stays.
    std::fs::write(index.join("notes.txt"), b"not an index").unwrap();
    let outcome = fixture.run(Some(PROJECT), now);
    assert!(outcome.ok, "{:?}", outcome.fields);
    let part = outcome
        .fields
        .get("index")
        .expect("storage step reports index");
    assert_eq!(u64_field(part, "pruned"), 0, "{part:?}");
    assert!(index.join("notes.txt").exists());
    assert!(index.join("empty-repo").is_dir());
}

#[test]
fn soak_storage_step_prunes_dispatcher_journals() {
    let now = SystemTime::now();
    let now_ms = now.duration_since(UNIX_EPOCH).unwrap().as_millis();
    let old_ms = now_ms - 30 * 86_400_000;
    let limits = retention_limits(&[("run_log_days", days(14))]);
    let fixture = Fixture::new(limits, vec![]);
    let dir = fixture.dir.join("dispatcher");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("telemetry.jsonl"),
        format!(
            "{{\"attempt_id\":\"a-old\",\"project_id\":\"p\",\"goal_id\":\"g\",\"task_id\":\"t\",\"recorded_at_ms\":{old_ms}}}\n\
             {{\"attempt_id\":\"a-fresh\",\"project_id\":\"p\",\"goal_id\":\"g\",\"task_id\":\"t\",\"recorded_at_ms\":{now_ms}}}\n\
             {{\"attempt_id\":\"a-unstamped\",\"project_id\":\"p\",\"goal_id\":\"g\",\"task_id\":\"t\"}}"
        ),
    )
    .unwrap();
    std::fs::write(
        dir.join("overdue.jsonl"),
        format!("{{\"tier\":\"T1\",\"observed_at_ms\":{old_ms}}}\n"),
    )
    .unwrap();
    std::fs::write(
        dir.join("plans.jsonl"),
        "{\"plan_id\":\"plan-1\",\"status\":\"planned\",\"goal\":\"v1\"}\n\
         {\"plan_id\":\"plan-1\",\"status\":\"routed\",\"goal\":\"v2\"}\n\
         {\"plan_id\":\"plan-2\",\"status\":\"routed\",\"goal\":\"solo\"}\n",
    )
    .unwrap();
    let outcome = fixture.run(Some(PROJECT), now);
    assert!(outcome.ok, "{:?}", outcome.fields);
    let dispatcher = outcome
        .fields
        .get("dispatcher")
        .expect("storage step reports dispatcher");
    assert_eq!(u64_field(dispatcher, "pruned"), 3, "{dispatcher:?}");
    let telemetry = std::fs::read_to_string(dir.join("telemetry.jsonl")).unwrap();
    assert!(
        telemetry.contains("a-fresh") && telemetry.contains("a-unstamped"),
        "{telemetry:?}"
    );
    assert!(!telemetry.contains("a-old"), "{telemetry:?}");
    #[cfg(target_os = "linux")]
    super::storage_sweep_step::assert_telemetry_reads_pruned_journal(&fixture.dir);
    let overdue = std::fs::read_to_string(dir.join("overdue.jsonl")).unwrap();
    assert!(!overdue.contains("T1"), "{overdue:?}");
    let plans = std::fs::read_to_string(dir.join("plans.jsonl")).unwrap();
    assert_eq!(plans.lines().count(), 2, "{plans:?}");
    assert!(
        plans.contains("\"v2\"") && plans.contains("plan-2"),
        "{plans:?}"
    );
}

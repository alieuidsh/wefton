//! A restarted turn never starts from nothing.
//!
//! Each test enters through the production brief builder
//! (`brief_for_turn`, the same function `host_turn::run` calls at turn
//! start) on a real `SessionCoordinator` with a scripted store and git.
//! Red here means a retry starts from nothing when it must not, or the
//! brief silently hides work the machine contract must carry.
#[allow(dead_code)]
#[allow(clippy::duplicate_mod)]
#[path = "../../../feature-ports/tests/it/u_n01_graph_owner_support/mod.rs"]
mod graph_support;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_contracts::platform_policy_records::{
    ClockReconcileResult, ClockReconcileStatus, OperationClock,
};
use wefton_contracts::platform_records::{ClockEvidence, PlatformScope};
use wefton_execution_ports::clock::ClockPort;
use wefton_execution_ports::process::{GitRunOutput, GitRunPort, ProcessPort};
use wefton_execution_ports::runner_host::RunnerHostPort;
use wefton_feature_ports::compose::{
    bind_service, open_service_graph, service_graph, service_handles,
};
use wefton_feature_ports::lifecycle::LifecycleService;
use wefton_feature_ports::messages::MessageRecovery;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::{
    AuditObligation, AuditedChange, DurableCommit, InsertRecord, LockOptions, StatePorts,
    StorePort, StoredRecord, VersionedPatch,
};

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn io_error(message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: message.into(),
        details: BTreeMap::new(),
    }
}

fn conflict(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Conflict,
        message: format!("fixture conflict: {reason}"),
        details: BTreeMap::new(),
    }
}

#[derive(Clone, Default)]
pub(super) struct MemStore {
    rows: Arc<Mutex<BTreeMap<(String, String), StoredRecord>>>,
    fail_get: Arc<Mutex<Vec<(String, String)>>>,
    fail_list: Arc<Mutex<Vec<String>>>,
    fail_project: Arc<Mutex<bool>>,
    fail_second_get: Arc<Mutex<Option<(String, String, usize)>>>,
}

impl MemStore {
    fn fail_get_for(&self, collection: &str, id: &str) {
        self.fail_get
            .lock()
            .unwrap()
            .push((collection.to_string(), id.to_string()));
    }

    fn fail_list_for(&self, collection: &str) {
        self.fail_list.lock().unwrap().push(collection.to_string());
    }
}

impl StorePort for MemStore {
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        if let Some((name, key, count)) = self.fail_second_get.lock().unwrap().as_mut()
            && name == collection
            && key == id
        {
            *count += 1;
            if *count == 2 {
                return Err(io_error("injected second get failure"));
            }
        }
        if self
            .fail_get
            .lock()
            .unwrap()
            .contains(&(collection.to_string(), id.to_string()))
        {
            return Err(io_error("injected get failure"));
        }
        Ok(self
            .rows
            .lock()
            .unwrap()
            .get(&(collection.to_string(), id.to_string()))
            .cloned())
    }

    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        if self
            .fail_list
            .lock()
            .unwrap()
            .contains(&collection.to_string())
        {
            return Err(io_error("injected list failure"));
        }
        Ok(self
            .rows
            .lock()
            .unwrap()
            .iter()
            .filter(|((name, _), row)| name == collection && predicate(row))
            .map(|(_, row)| row.clone())
            .collect())
    }

    fn insert(
        &self,
        collection: &str,
        record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        let mut rows = self.rows.lock().unwrap();
        let key = (collection.to_string(), record.id.clone());
        if rows.contains_key(&key) {
            return Err(conflict("duplicate"));
        }
        let row = StoredRecord {
            id: record.id.clone(),
            version: 1,
            fields: record.fields.clone(),
        };
        rows.insert(key, row.clone());
        Ok(DurableCommit { value: row })
    }

    fn update(
        &self,
        collection: &str,
        id: &str,
        version: Option<u64>,
        mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        let mut rows = self.rows.lock().unwrap();
        let key = (collection.to_string(), id.to_string());
        let old = rows.get(&key).ok_or_else(|| conflict("missing"))?;
        if version.is_some_and(|version| version != old.version) {
            return Err(conflict("stale"));
        }
        let mut next = old.clone();
        if let Some(replacement) = mutator(&mut next)? {
            next = replacement;
        }
        next.version = old.version + 1;
        rows.insert(key, next.clone());
        Ok(DurableCommit { value: next })
    }

    fn update_many(
        &self,
        _: &str,
        _: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        panic!("unexpected update_many");
    }

    fn delete(
        &self,
        collection: &str,
        id: &str,
        version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        let mut rows = self.rows.lock().unwrap();
        let key = (collection.to_string(), id.to_string());
        match rows.get(&key) {
            None => Ok(DurableCommit { value: false }),
            Some(old) => {
                if version.is_some_and(|version| version != old.version) {
                    return Err(conflict("stale"));
                }
                rows.remove(&key);
                Ok(DurableCommit { value: true })
            }
        }
    }

    fn prune(
        &self,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
        _: bool,
    ) -> Result<Vec<String>, WeftonError> {
        panic!("unexpected prune");
    }

    fn archive_and_prune(
        &self,
        _: &str,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
        _: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        panic!("unexpected archive");
    }

    fn commit_batch(&self, changes: &[AuditedChange]) -> Result<DurableCommit<()>, WeftonError> {
        // One batch, like the real store: staged first, so a clash
        // anywhere commits nothing, with the same conflict rules the
        // single writes above use (duplicate, missing, stale).
        let mut rows = self.rows.lock().unwrap();
        let mut next = rows.clone();
        for change in changes {
            match change {
                AuditedChange::Insert { collection, record } => {
                    let key = (collection.clone(), record.id.clone());
                    if next.contains_key(&key) {
                        return Err(conflict("duplicate"));
                    }
                    next.insert(
                        key,
                        StoredRecord {
                            id: record.id.clone(),
                            version: 1,
                            fields: record.fields.clone(),
                        },
                    );
                }
                AuditedChange::Replace { collection, record } => {
                    let key = (collection.clone(), record.id.clone());
                    let previous = next.get(&key).ok_or_else(|| conflict("missing"))?;
                    if previous.version != record.version {
                        return Err(conflict("stale"));
                    }
                    let mut updated = record.clone();
                    updated.version += 1;
                    next.insert(key, updated);
                }
                AuditedChange::Delete {
                    collection,
                    id,
                    version,
                } => {
                    let key = (collection.clone(), id.clone());
                    let previous = next.get(&key).ok_or_else(|| conflict("missing"))?;
                    if previous.version != *version {
                        return Err(conflict("stale"));
                    }
                    next.remove(&key);
                }
                AuditedChange::Fence { .. } => panic!("unexpected fence in commit_batch"),
            }
        }
        *rows = next;
        Ok(DurableCommit { value: () })
    }

    fn commit_audited(
        &self,
        _: &[AuditedChange],
        _: &[AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        panic!("unexpected commit_audited");
    }

    fn acquire_file_lock(
        &self,
        path: &Path,
        _: &LockOptions,
    ) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
        // This in-memory rig has no concurrent turns. The real seat-lock
        // exclusion is exercised by the installed-command test.
        assert_eq!(path.parent(), Some(Path::new("locks")));
        assert!(
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("seat-turn-"))
        );
        struct Held;
        impl wefton_state_ports::store::AdvisoryLock for Held {
            fn touch(&self) -> Result<(), WeftonError> {
                Ok(())
            }
            fn release(self: Box<Self>) -> Result<(), WeftonError> {
                Ok(())
            }
        }
        Ok(Box::new(Held))
    }
}

#[derive(Clone, Default)]
struct MemAudit;

impl wefton_state_ports::audit::AuditPort for MemAudit {
    fn read_tail(
        &self,
        _: usize,
        _: &mut dyn FnMut(u64),
    ) -> Result<Vec<wefton_state_ports::audit::AuditRecord>, WeftonError> {
        Ok(Vec::new())
    }

    fn read_since(
        &self,
        _: u64,
        _: &mut dyn FnMut(u64),
    ) -> Result<Vec<wefton_state_ports::audit::AuditRecord>, WeftonError> {
        Ok(Vec::new())
    }

    fn append(
        &self,
        _: &wefton_state_ports::audit::SanitizedAuditEvent,
        _: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditRecord, WeftonError> {
        panic!("unexpected audit append");
    }

    fn verify(
        &self,
        _: &wefton_state_ports::audit::AuditVerifyOptions,
        _: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditVerification, WeftonError> {
        panic!("unexpected audit verify");
    }

    fn archive(
        &self,
        _: &wefton_state_ports::audit::AuditArchiveRequest,
        _: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditArchiveResult, WeftonError> {
        panic!("unexpected audit archive");
    }
}

#[derive(Clone)]
struct MemState {
    store: MemStore,
    audit: MemAudit,
}

impl StatePorts for MemState {
    fn store(&self) -> &dyn StorePort {
        &self.store
    }

    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        &self.audit
    }

    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        panic!("unexpected filesystem port");
    }

    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        panic!("unexpected credential port");
    }

    fn project_store(&self, project_id: &str) -> Result<&dyn StorePort, WeftonError> {
        assert_eq!(project_id, "p1", "the break rig hosts a single project");
        if *self.store.fail_project.lock().unwrap() {
            return Err(io_error("injected project store failure"));
        }
        Ok(&self.store)
    }
}

struct ScriptClock;

impl ClockPort for ScriptClock {
    fn now(&self) -> SystemTime {
        UNIX_EPOCH + Duration::from_millis(1_700_000_000_000)
    }

    fn sleep(&self, _: u64) {}

    fn reconcile_clock(
        &self,
        operation: &OperationClock,
    ) -> Result<ClockReconcileResult, WeftonError> {
        Ok(ClockReconcileResult {
            interface_revision: operation.interface_revision.clone(),
            schema_version: operation.schema_version,
            request_id: operation.request_id.clone(),
            scope: operation.scope.clone(),
            reason_code: String::new(),
            status: ClockReconcileStatus::WithinDeadline,
            remaining_ms: operation.remaining_ms,
            elapsed_awake_ms: operation.elapsed_awake_ms,
            elapsed_suspend_ms: operation.elapsed_suspend_ms,
            clock_evidence: ClockEvidence::Verified,
            evidence_ref: None,
        })
    }
}

struct NoopHost;

impl RunnerHostPort for NoopHost {
    fn compare_start(
        &self,
        _: u64,
        _: u64,
    ) -> Option<wefton_execution_ports::runner_host::StartComparison> {
        None
    }

    fn daemon_spawn_request(
        &self,
        _: &str,
    ) -> Result<wefton_execution_ports::process::ProcessSpawnRequest, WeftonError> {
        panic!("unexpected daemon request");
    }

    fn self_pid(&self) -> Result<u32, WeftonError> {
        Ok(4242)
    }

    fn process_start_identity(
        &self,
        _: u32,
        _: Duration,
    ) -> Result<Option<SystemTime>, WeftonError> {
        Ok(None)
    }

    fn terminate_tree(
        &self,
        _: u32,
        _: Option<SystemTime>,
        _: wefton_execution_ports::runner_host::RunnerTerminationPolicy,
        _: Duration,
    ) -> Result<wefton_execution_ports::runner_host::RunnerTerminationOutcome, WeftonError> {
        panic!("unexpected terminate_tree");
    }
}

struct NoopProc;

impl ProcessPort for NoopProc {
    fn signal_tree(
        &self,
        _: &wefton_execution_ports::process::SignalTarget,
        _: bool,
    ) -> Result<bool, WeftonError> {
        panic!("unexpected signal");
    }

    fn process_zombie(&self, _: u32) -> Result<bool, WeftonError> {
        Ok(false)
    }

    fn wait_exit(
        &self,
        _: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        _: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<Option<wefton_execution_ports::process::ChildExit>, WeftonError> {
        panic!("unexpected wait");
    }

    fn spawn_detached(
        &self,
        _: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError> {
        panic!("unexpected spawn");
    }

    fn spawn(
        &self,
        _: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<wefton_execution_ports::process::ChildHandle, WeftonError> {
        panic!("unexpected spawn");
    }

    fn check_fresh_identity(
        &self,
        _: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult, WeftonError> {
        panic!("unexpected identity check");
    }

    fn sample_activity(
        &self,
        _: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        panic!("unexpected sample");
    }

    fn close_tree(
        &self,
        _: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
        panic!("unexpected tree close");
    }
}

/// Scripted git: `log` answers with the canned commits, `status` with the
/// canned files, everything else fails closed like a broken repo. Either
/// can be failed outright (timeout, 64MB capture cap, broken repo).
struct ScriptGit {
    log_out: Mutex<Vec<u8>>,
    status_out: Mutex<Vec<u8>>,
    fail_log: bool,
    fail_status: bool,
    calls: AtomicU64,
    /// What `rev-list --count` answers; without it, the canned log lines.
    count_out: Mutex<Option<usize>>,
    /// What `rev-parse --verify <name>` answers; missing names fail.
    rev_parse: Mutex<BTreeMap<String, String>>,
}

impl ScriptGit {
    fn new(log: &str, status: &str) -> Self {
        Self {
            log_out: Mutex::new(log.as_bytes().to_vec()),
            status_out: Mutex::new(status.as_bytes().to_vec()),
            fail_log: false,
            fail_status: false,
            calls: AtomicU64::new(0),
            count_out: Mutex::new(None),
            rev_parse: Mutex::new(BTreeMap::new()),
        }
    }
}

impl GitRunPort for ScriptGit {
    fn run_git(
        &self,
        _: &Path,
        args: &[String],
        _: &wefton_contracts::child_env::ChildEnvironment,
        _: Option<&[u8]>,
        _repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<GitRunOutput, WeftonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let out = if args.iter().any(|arg| arg == "log") {
            if self.fail_log {
                return Ok(GitRunOutput {
                    exit_code: 1,
                    stdout: Vec::new(),
                    stderr: Vec::new(),
                });
            }
            self.log_out.lock().unwrap().clone()
        } else if args.iter().any(|arg| arg == "status") {
            if self.fail_status {
                return Ok(GitRunOutput {
                    exit_code: 1,
                    stdout: Vec::new(),
                    stderr: Vec::new(),
                });
            }
            self.status_out.lock().unwrap().clone()
        } else if args.iter().any(|arg| arg == "rev-list") {
            let count = match *self.count_out.lock().unwrap() {
                Some(count) => count,
                None => String::from_utf8_lossy(&self.log_out.lock().unwrap())
                    .lines()
                    .count(),
            };
            format!("{count}\n").into_bytes()
        } else if args.iter().any(|arg| arg == "rev-parse") {
            let name = args.last().cloned().unwrap_or_default();
            match self.rev_parse.lock().unwrap().get(&name).cloned() {
                Some(sha) => format!("{sha}\n").into_bytes(),
                None => {
                    return Ok(GitRunOutput {
                        exit_code: 1,
                        stdout: Vec::new(),
                        stderr: Vec::new(),
                    });
                }
            }
        } else {
            return Ok(GitRunOutput {
                exit_code: 1,
                stdout: Vec::new(),
                stderr: Vec::new(),
            });
        };
        Ok(GitRunOutput {
            exit_code: 0,
            stdout: out,
            stderr: Vec::new(),
        })
    }
}

struct NoopLifecycle;

use wefton_contracts::platform_tree_records as tr;
impl LifecycleService for NoopLifecycle {
    fn stop_intent_revision(&self, _: &PlatformScope) -> Result<u64, WeftonError> {
        Ok(0)
    }
    fn list_registered_trees(
        &self,
        _: &PlatformScope,
    ) -> Result<Vec<tr::ProcessTreeIdentity>, WeftonError> {
        Ok(Vec::new())
    }
    fn register_tree(
        &self,
        _: &tr::ProcessTreeIdentity,
    ) -> Result<tr::TreeRegistrationResult, WeftonError> {
        panic!("unexpected register");
    }
    fn acquire_claim(
        &self,
        _: &wefton_feature_ports::lifecycle::LifecycleClaimAcquireRequest,
    ) -> Result<tr::LifecycleClaimResult, WeftonError> {
        panic!("unexpected acquire");
    }
    fn release_claim(
        &self,
        _: &wefton_feature_ports::lifecycle::LifecycleClaimReleaseRequest,
    ) -> Result<tr::LifecycleClaimResult, WeftonError> {
        panic!("unexpected release");
    }
    fn liveness(&self, _: &tr::TreeLivenessRequest) -> Result<tr::TreeLivenessResult, WeftonError> {
        panic!("unexpected liveness");
    }
    fn close(&self, _: &tr::TreeCloseRequest) -> Result<tr::TreeCloseResult, WeftonError> {
        panic!("unexpected close");
    }
}

struct NoopLifecycleClocks;

impl wefton_feature_ports::lifecycle_events::LifecycleClocks for NoopLifecycleClocks {
    fn start_clock(
        &self,
        _: &str,
        _: &PlatformScope,
        _: u64,
        _: &str,
        _: u64,
    ) -> Result<OperationClock, WeftonError> {
        panic!("unexpected start clock");
    }

    fn clock(&self, _: &str) -> Result<OperationClock, WeftonError> {
        panic!("unexpected clock");
    }

    fn reconcile_clock(&self, _: &OperationClock) -> Result<ClockReconcileResult, WeftonError> {
        panic!("unexpected reconcile");
    }
}

struct NoopMessages;

impl MessageRecovery for NoopMessages {
    fn flush_journal(
        &self,
        _: &wefton_contracts::platform_recovery_records::RecoveryFlushRequest,
    ) -> Result<wefton_contracts::platform_recovery_records::RecoveryFlushResult, WeftonError> {
        panic!("unexpected flush");
    }

    fn settle_message(
        &self,
        _: &str,
    ) -> Result<wefton_feature_ports::messages::SettlementResult, WeftonError> {
        panic!("unexpected settle message");
    }

    fn stage_reply(
        &self,
        _: &wefton_feature_ports::messages::ReplySettlement,
    ) -> Result<wefton_feature_ports::messages::SettlementResult, WeftonError> {
        panic!("unexpected stage reply");
    }

    fn settle_reply(
        &self,
        _: &wefton_feature_ports::messages::ReplySettlement,
    ) -> Result<wefton_feature_ports::messages::SettlementResult, WeftonError> {
        panic!("unexpected settle reply");
    }
}

pub(super) struct Rig {
    pub(super) coordinator: super::SessionCoordinator,
    pub(super) store: MemStore,
    _graph: wefton_feature_ports::compose::ServiceGraph,
}

pub(super) fn rig(log: &str, status: &str) -> Rig {
    rig_opts(log, status, false, false, None, &[])
}

fn rig_count(log: &str, status: &str, count: usize) -> Rig {
    rig_opts(log, status, false, false, Some(count), &[])
}

fn rig_rev(log: &str, status: &str, rev: &[(&str, &str)]) -> Rig {
    rig_opts(log, status, false, false, None, rev)
}

fn rig_opts(
    log: &str,
    status: &str,
    fail_log: bool,
    fail_status: bool,
    count: Option<usize>,
    rev: &[(&str, &str)],
) -> Rig {
    let store = MemStore::default();
    let state: Arc<dyn StatePorts> = Arc::new(MemState {
        store: store.clone(),
        audit: MemAudit,
    });
    let mut graph = service_graph(1).unwrap();
    let services = Arc::new(service_handles(&graph));
    let owner = graph_support::owner();
    for (_, stub) in graph_support::bindings(&owner) {
        bind_service(&services, stub).unwrap();
    }
    open_service_graph(&mut graph, &graph_support::deadline()).unwrap();
    let coordinator = super::SessionCoordinator {
        intent_started: Default::default(),
        pending_read_notices: Default::default(),
        intent_cursor: Default::default(),
        stall_zero: false,
        resource_ports: Default::default(),
        _store: state,
        _data_dir: std::path::PathBuf::from("break-rig-data-dir"),
        _resources: Arc::new(|| "break-rig".into()),
        _held: Arc::new(wefton_foundation::redact::held_value_registry()),
        _clock: Arc::new(ScriptClock),
        _platform_scope: PlatformScope {
            os: "linux".into(),
            user_identity: "break-rig-user".into(),
            data_dir_identity: "break-rig-data-dir".into(),
            project_id: Some("p1".into()),
        },
        _running_hosts: Arc::new(Mutex::new(super::running_host::Registry::default())),
        _transports: Vec::new(),
        _retained_backend: None,
        _retained_planner: None,
        _process: Arc::new(NoopProc),
        _git_run: Arc::new({
            let mut git = ScriptGit::new(log, status);
            git.fail_log = fail_log;
            git.fail_status = fail_status;
            *git.count_out.lock().unwrap() = count;
            *git.rev_parse.lock().unwrap() = rev
                .iter()
                .map(|(name, sha)| (name.to_string(), sha.to_string()))
                .collect();
            git
        }),
        _child_env: BTreeMap::new(),
        _runner_host: Arc::new(NoopHost),
        _skill_folders: None,
        _brief_guard: None,
        _l1_staging: None,
        _l1_prompt_override: None,
        _mod_store: None,
        _lifecycle: Arc::new(NoopLifecycle),
        _lifecycle_clocks: Arc::new(NoopLifecycleClocks),
        _messages: Arc::new(NoopMessages),
        _services: services,
        native_standalone: false,
    };
    Rig {
        coordinator,
        store,
        _graph: graph,
    }
}

fn seed(rig: &Rig, collection: &str, id: &str, pairs: Vec<(&str, JsonValue)>) {
    rig.store
        .insert(
            collection,
            &InsertRecord {
                id: id.to_string(),
                fields: pairs
                    .into_iter()
                    .map(|(key, value)| (key.to_string(), value))
                    .collect(),
            },
        )
        .unwrap();
}

/// A seated agent holding a worktree with work, and an open task assigned to it.
fn seed_seat(rig: &Rig, agent: &str, task: &str, base: &str) {
    seed(
        rig,
        "agents",
        agent,
        vec![
            ("projectId", text("p1")),
            (
                "worktree",
                text(if cfg!(windows) {
                    r"C:\break-seat"
                } else {
                    "/tmp/break-seat"
                }),
            ),
            ("base", text(base)),
        ],
    );
    seed(
        rig,
        "tasks",
        task,
        vec![
            ("projectId", text("p1")),
            ("assignee", text(agent)),
            ("assignedBase", text(base)),
            ("state", text("IN_PROGRESS")),
        ],
    );
}

fn commit_line(n: usize) -> String {
    format!("{:040x} work item {n}", n + 1)
}

/// Control: a worker turn for its task is told the leftover commit.
#[test]
fn break_control_worker_brief_names_commit() {
    let rig = rig(&commit_line(0), "");
    seed_seat(
        &rig,
        "w1",
        "task_a",
        "base00000000000000000000000000000000000000",
    );
    let brief = super::retry_brief::brief_for_turn(
        &rig.coordinator,
        "p1",
        "w1",
        Some("task_a"),
        "msg_1",
        "worker",
    );
    assert!(
        brief.contains(&format!("RETRY-COMMIT: {:040x}", 1)),
        "control failed, the rig is wrong: {brief:?}"
    );
}

/// Control: nothing leftover means an empty brief; ordinary turns read
/// nothing new.
#[test]
fn break_control_empty_seat_empty_brief() {
    let rig = rig("", "");
    seed_seat(
        &rig,
        "w1",
        "task_a",
        "base00000000000000000000000000000000000000",
    );
    let brief = super::retry_brief::brief_for_turn(
        &rig.coordinator,
        "p1",
        "w1",
        Some("task_a"),
        "msg_1",
        "worker",
    );
    assert!(brief.is_empty(), "noise on an ordinary turn: {brief:?}");
}

/// BREAK S1 (real entry, every sibling): a seated integrator turn restarts
/// while its seat holds a leftover commit, and gets the seat brief like any
/// other seat with a worktree of its own. A leader or dispatcher holds no
/// worktree of its own and gets none.
#[test]
fn break_seated_roles_are_briefed() {
    let seated = rig(&commit_line(0), "");
    seed_seat(
        &seated,
        "w1",
        "task_a",
        "base00000000000000000000000000000000000000",
    );
    let brief = super::retry_brief::brief_for_turn(
        &seated.coordinator,
        "p1",
        "w1",
        Some("task_a"),
        "msg_1",
        "integrator",
    );
    assert!(
        brief.contains(&format!("RETRY-COMMIT: {:040x}", 1)),
        "integrator: seat holds a commit but the retry starts from nothing: {brief:?}"
    );
    // A leader or dispatcher holds no worktree of its own and gets no brief.
    for role in ["leader", "dispatcher"] {
        let rig = rig(&commit_line(0), "");
        seed_seat(
            &rig,
            "w1",
            "task_a",
            "base00000000000000000000000000000000000000",
        );
        let brief = super::retry_brief::brief_for_turn(
            &rig.coordinator,
            "p1",
            "w1",
            Some("task_a"),
            "msg_1",
            role,
        );
        assert!(
            brief.is_empty(),
            "{role}: no seat worktree of its own, so no brief: {brief:?}"
        );
    }
}

/// BREAK S2 (real entry): a worker turn with no task binding (the message
/// names no task and the seat's assignments are ambiguous, so admission
/// records none) restarts while its seat holds a leftover commit.
#[test]
fn break_taskless_worker_is_briefed() {
    let rig = rig(&commit_line(0), "");
    seed_seat(
        &rig,
        "w1",
        "task_a",
        "base00000000000000000000000000000000000000",
    );
    let brief =
        super::retry_brief::brief_for_turn(&rig.coordinator, "p1", "w1", None, "msg_1", "worker");
    assert!(
        !brief.is_empty(),
        "worker without a task binding starts from nothing despite a seat commit"
    );
}

/// BREAK S4 (two at the same time): one seat works two tasks. The brief
/// memory is per agent, so the second brief wipes the first task's, and a
/// turn that then ignores task A's brief is never named to the leader.
#[test]
fn break_brief_memory_survives_two_tasks() {
    let rig = rig(&commit_line(0), "");
    seed_seat(
        &rig,
        "w1",
        "task_a",
        "base00000000000000000000000000000000000000",
    );
    seed(
        &rig,
        "tasks",
        "task_b",
        vec![
            ("projectId", text("p1")),
            ("assignee", text("w1")),
            (
                "assignedBase",
                text("base00000000000000000000000000000000000000"),
            ),
            ("state", text("IN_PROGRESS")),
        ],
    );
    let first = super::retry_brief::brief_for_turn(
        &rig.coordinator,
        "p1",
        "w1",
        Some("task_a"),
        "msg_a",
        "worker",
    );
    assert!(!first.is_empty());
    let second = super::retry_brief::brief_for_turn(
        &rig.coordinator,
        "p1",
        "w1",
        Some("task_b"),
        "msg_b",
        "worker",
    );
    assert!(!second.is_empty());
    let kept = super::retry_brief::brief_commits_for(&rig.coordinator, "p1", "w1", "task_a");
    assert_eq!(
        kept,
        vec![format!("{:040x}", 1)],
        "task A's brief memory was wiped by task B's; ignored work goes unnamed"
    );
}

/// BREAK S5 (bounds): 25 leftover commits. The newest 20 are named, then
/// the number of the others and the git command that lists them; the memory
/// holds the range, so the ignore-detector still sees every one of them.
#[test]
fn break_many_commits_all_named_and_remembered() {
    let log = (0..25)
        .rev()
        .map(commit_line)
        .collect::<Vec<_>>()
        .join("\n");
    let rig = rig(&log, "");
    seed_seat(
        &rig,
        "w1",
        "task_a",
        "base00000000000000000000000000000000000000",
    );
    let brief = super::retry_brief::brief_for_turn(
        &rig.coordinator,
        "p1",
        "w1",
        Some("task_a"),
        "msg_1",
        "worker",
    );
    // The newest 20 (ids 6..=25) are named; the 5 older ones are counted.
    for n in 5..25 {
        assert!(
            brief.contains(&format!("RETRY-COMMIT: {:040x}", n + 1)),
            "newest commit {} hidden from the machine contract: {brief:?}",
            n + 1
        );
    }
    for n in 0..5 {
        assert!(
            !brief.contains(&format!("RETRY-COMMIT: {:040x}", n + 1)),
            "older commit {} named past the cap: {brief:?}",
            n + 1
        );
    }
    assert!(
        brief.contains("(+5 more"),
        "the others are not counted: {brief:?}"
    );
    assert!(
        brief.contains("git log") && brief.contains("base00000000000000000000000000000000000000"),
        "no git command lists the others: {brief:?}"
    );
    let kept = super::retry_brief::brief_commits_for(&rig.coordinator, "p1", "w1", "task_a");
    assert_eq!(
        kept.len(),
        25,
        "ignore-detector blind past the cap: {}",
        kept.len()
    );
}

/// BREAK S7 (sheet: a verdict written and not recorded): a reviewer's
/// correction ask kept a complete VERDICT reply, then the turn died before
/// it was recorded and recovery could not settle it. The retry of that
/// same correction ask must be told the written verdict.
#[test]
fn break_correction_retry_is_told_kept_verdict() {
    let rig = rig("", "");
    seed(
        &rig,
        "messages",
        "review_1",
        vec![(
            "body",
            JsonValue::Object(BTreeMap::from([("kind".into(), text("review_request"))])),
        )],
    );
    seed(
        &rig,
        "messages",
        "correct_1",
        vec![
            (
                "body",
                JsonValue::Object(BTreeMap::from([(
                    "kind".into(),
                    text("verdict_correction"),
                )])),
            ),
            ("project_id", text("p1")),
            ("to", text("rev1")),
            ("correlation_id", text("review_1")),
        ],
    );
    seed(
        &rig,
        "turn-intents",
        "turn_dead",
        vec![
            ("projectId", text("p1")),
            ("agentId", text("rev1")),
            ("role", text("reviewer")),
            ("messageId", text("correct_1")),
            ("turnId", text("turn_dead")),
            ("sessionId", text("session_dead")),
            ("early", JsonValue::Bool(false)),
            (
                "reply",
                text("reviewed the diff\nVERDICT PASS the work is complete"),
            ),
            ("unanswered", text("")),
        ],
    );
    let brief = super::retry_brief::brief_for_turn(
        &rig.coordinator,
        "p1",
        "rev1",
        None,
        "correct_1",
        "reviewer",
    );
    assert!(
        brief.contains("RETRY-VERDICT:"),
        "the written verdict was not named to the retry: {brief:?}"
    );
    assert!(
        brief.contains("correction ask"),
        "the reviewer was not told which ask the verdict was kept under: {brief:?}"
    );
}

/// A quoted or fenced `VERDICT` example in an interrupted reviewer's reply
/// is not a written verdict: the retry brief must not hand it to the next
/// turn as `RETRY-VERDICT`.
#[test]
fn break_quoted_verdict_example_is_not_a_kept_verdict() {
    for (name, reply) in [
        (
            "fenced",
            "reviewing the diff\n```\nVERDICT PASS example from the docs\n```\ninterrupted",
        ),
        (
            "quoted",
            "reviewing the diff\n> VERDICT FAIL quoted from the brief\ninterrupted",
        ),
    ] {
        let rig = rig("", "");
        seed(
            &rig,
            "messages",
            "review_1",
            vec![(
                "body",
                JsonValue::Object(BTreeMap::from([("kind".into(), text("review_request"))])),
            )],
        );
        seed(
            &rig,
            "messages",
            "correct_1",
            vec![
                (
                    "body",
                    JsonValue::Object(BTreeMap::from([(
                        "kind".into(),
                        text("verdict_correction"),
                    )])),
                ),
                ("project_id", text("p1")),
                ("to", text("rev1")),
                ("correlation_id", text("review_1")),
            ],
        );
        seed(
            &rig,
            "turn-intents",
            "turn_dead",
            vec![
                ("projectId", text("p1")),
                ("agentId", text("rev1")),
                ("role", text("reviewer")),
                ("messageId", text("correct_1")),
                ("turnId", text("turn_dead")),
                ("sessionId", text("session_dead")),
                ("early", JsonValue::Bool(false)),
                ("reply", text(reply)),
                ("unanswered", text("")),
            ],
        );
        let brief = super::retry_brief::brief_for_turn(
            &rig.coordinator,
            "p1",
            "rev1",
            None,
            "correct_1",
            "reviewer",
        );
        assert!(
            !brief.contains("RETRY-VERDICT:"),
            "{name}: a quoted example must not be handed over as the verdict: {brief:?}"
        );
    }
    // Control: a real verdict line next to a fenced example still counts,
    // and the example is not the line that is handed over.
    let rig = rig("", "");
    seed(
        &rig,
        "messages",
        "review_1",
        vec![(
            "body",
            JsonValue::Object(BTreeMap::from([("kind".into(), text("review_request"))])),
        )],
    );
    seed(
        &rig,
        "messages",
        "correct_1",
        vec![
            (
                "body",
                JsonValue::Object(BTreeMap::from([(
                    "kind".into(),
                    text("verdict_correction"),
                )])),
            ),
            ("project_id", text("p1")),
            ("to", text("rev1")),
            ("correlation_id", text("review_1")),
        ],
    );
    seed(
        &rig,
        "turn-intents",
        "turn_dead",
        vec![
            ("projectId", text("p1")),
            ("agentId", text("rev1")),
            ("role", text("reviewer")),
            ("messageId", text("correct_1")),
            ("turnId", text("turn_dead")),
            ("sessionId", text("session_dead")),
            ("early", JsonValue::Bool(false)),
            (
                "reply",
                text(
                    "reviewed the diff\n```\nVERDICT FAIL example\n```\nVERDICT PASS the work is complete",
                ),
            ),
            ("unanswered", text("")),
        ],
    );
    let brief = super::retry_brief::brief_for_turn(
        &rig.coordinator,
        "p1",
        "rev1",
        None,
        "correct_1",
        "reviewer",
    );
    assert!(
        brief.contains("RETRY-VERDICT: VERDICT PASS the work is complete"),
        "the real verdict line counts: {brief:?}"
    );
}

/// BREAK S6 (bounds, slow partner): `git status` fails (timeout, 64MB
/// capture cap, broken repo) while a leftover commit exists. The brief
/// must not claim "Uncommitted files: none" — unknown is not none.
#[test]
fn break_unreadable_status_is_not_none() {
    let rig = rig_opts(&commit_line(0), "", false, true, None, &[]);
    seed_seat(
        &rig,
        "w1",
        "task_a",
        "base00000000000000000000000000000000000000",
    );
    let brief = super::retry_brief::brief_for_turn(
        &rig.coordinator,
        "p1",
        "w1",
        Some("task_a"),
        "msg_1",
        "worker",
    );
    assert!(!brief.is_empty());
    assert!(
        !brief.contains("Uncommitted files: none"),
        "git failed but the brief claims none: {brief:?}"
    );
    assert!(
        brief.contains("unknown:"),
        "an unreadable git status is not told as unknown: {brief:?}"
    );
}

/// A base that is not a revision is told as unknown, never as none.
#[test]
fn break_unsafe_base_is_not_none() {
    let rig = rig(&commit_line(0), "");
    seed_seat(&rig, "w1", "task_a", "-not-a-rev");
    let brief = super::retry_brief::brief_for_turn(
        &rig.coordinator,
        "p1",
        "w1",
        Some("task_a"),
        "msg_1",
        "worker",
    );
    assert!(!brief.is_empty());
    assert!(
        brief.contains("unknown:"),
        "an unsafe base is not told: {brief:?}"
    );
}

/// A worker turn with no task binding is briefed from the seat: the commits
/// are named as the seat's with the task unclear, and told to look first.
#[test]
fn break_taskless_brief_names_seat_and_asks_to_look() {
    let rig = rig(&commit_line(0), "");
    seed_seat(
        &rig,
        "w1",
        "task_a",
        "base00000000000000000000000000000000000000",
    );
    let brief =
        super::retry_brief::brief_for_turn(&rig.coordinator, "p1", "w1", None, "msg_1", "worker");
    assert!(
        brief.contains("commits of this seat; the task is not clear"),
        "the seat commits are not named as such: {brief:?}"
    );
    assert!(
        brief.contains("Look at them first"),
        "no look-first instruction: {brief:?}"
    );
    assert!(
        brief.contains(&format!("RETRY-COMMIT: {:040x}", 1)),
        "the seat commit is not named: {brief:?}"
    );
}

/// The remembered brief range for one task, if any.
fn brief_range(store: &MemStore, agent: &str, task: &str) -> Option<(String, String)> {
    let row = store.get("agents", agent).ok()??;
    let JsonValue::Object(note) = row.fields.get("retryBrief")? else {
        return None;
    };
    let JsonValue::Object(tasks) = note.get("tasks")? else {
        return None;
    };
    let JsonValue::Object(entry) = tasks.get(task)? else {
        return None;
    };
    let (JsonValue::String(base), JsonValue::String(tip)) = (entry.get("base")?, entry.get("tip")?)
    else {
        return None;
    };
    Some((base.clone(), tip.clone()))
}

/// A second rig that reads and writes the first rig's store: a later turn
/// with different git answers on the same seat.
fn reshare(rig: &mut Rig, store: &MemStore) {
    rig.store = store.clone();
    rig.coordinator._store = Arc::new(MemState {
        store: store.clone(),
        audit: MemAudit,
    });
}

/// The remembered earlier ranges for one task, if any.
fn brief_earlier(store: &MemStore, agent: &str, task: &str) -> Vec<(String, String, String)> {
    let row = match store.get("agents", agent).ok().flatten() {
        Some(row) => row,
        None => return Vec::new(),
    };
    let Some(JsonValue::Object(note)) = row.fields.get("retryBrief") else {
        return Vec::new();
    };
    let Some(JsonValue::Object(tasks)) = note.get("tasks") else {
        return Vec::new();
    };
    let Some(JsonValue::Object(entry)) = tasks.get(task) else {
        return Vec::new();
    };
    let Some(JsonValue::Array(earlier)) = entry.get("earlier") else {
        return Vec::new();
    };
    earlier
        .iter()
        .filter_map(|range| {
            let JsonValue::Object(range) = range else {
                return None;
            };
            let (JsonValue::String(name), JsonValue::String(head), JsonValue::String(tip)) =
                (range.get("name")?, range.get("head")?, range.get("tip")?)
            else {
                return None;
            };
            Some((name.clone(), head.clone(), tip.clone()))
        })
        .collect()
}

fn note_moved(store: &MemStore, agent: &str, task: &str, earlier: &str) {
    store
        .update("agents", agent, None, &mut |row| {
            row.fields.insert(
                "folderMoved".into(),
                JsonValue::Object(BTreeMap::from([
                    ("task".into(), text(task)),
                    ("earlier".into(), text(earlier)),
                ])),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
}

fn rebase_task(store: &MemStore, task: &str, base: &str) {
    store
        .update("tasks", task, None, &mut |row| {
            row.fields.insert("assignedBase".into(), text(base));
            Ok(Some(row.clone()))
        })
        .unwrap();
}

/// A task row or agent row that cannot be read is briefed as unknown, with
/// the look-first instruction — never as nothing.
#[test]
fn break_unreadable_rows_are_unknown() {
    for (collection, id) in [("tasks", "task_a"), ("agents", "w1")] {
        let rig = rig(&commit_line(0), "");
        seed_seat(
            &rig,
            "w1",
            "task_a",
            "base00000000000000000000000000000000000000",
        );
        rig.store.fail_get_for(collection, id);
        let brief = super::retry_brief::brief_for_turn(
            &rig.coordinator,
            "p1",
            "w1",
            Some("task_a"),
            "msg_1",
            "worker",
        );
        assert!(
            !brief.is_empty(),
            "{collection}/{id} unreadable but the brief is empty"
        );
        assert!(
            brief.contains("unknown:"),
            "{collection}/{id} unreadable but not told as unknown: {brief:?}"
        );
        assert!(
            brief.contains("Look at"),
            "{collection}/{id} unreadable but no look-first instruction: {brief:?}"
        );
    }
}

/// A taskless worker whose assignment list cannot be read is told the seat
/// is unknown — the failure is never an empty list.
#[test]
fn break_taskless_list_failure_is_unknown() {
    let rig = rig(&commit_line(0), "");
    seed_seat(
        &rig,
        "w1",
        "task_a",
        "base00000000000000000000000000000000000000",
    );
    rig.store.fail_list_for("tasks");
    let brief =
        super::retry_brief::brief_for_turn(&rig.coordinator, "p1", "w1", None, "msg_1", "worker");
    assert!(
        !brief.is_empty(),
        "the assignment list failed but the brief is empty"
    );
    assert!(
        brief.contains("unknown:"),
        "the failed list is not told as unknown: {brief:?}"
    );
    assert!(
        brief.contains("Look at"),
        "no look-first instruction: {brief:?}"
    );
}

/// A taskless worker's open task without any base is unknown and named —
/// never silently dropped from the union.
#[test]
fn break_taskless_missing_base_is_unknown() {
    let rig = rig("", "");
    seed(
        &rig,
        "agents",
        "w1",
        vec![
            ("projectId", text("p1")),
            (
                "worktree",
                text(if cfg!(windows) {
                    r"C:\break-seat"
                } else {
                    "/tmp/break-seat"
                }),
            ),
        ],
    );
    seed(
        &rig,
        "tasks",
        "task_a",
        vec![
            ("projectId", text("p1")),
            ("assignee", text("w1")),
            ("state", text("IN_PROGRESS")),
        ],
    );
    let brief =
        super::retry_brief::brief_for_turn(&rig.coordinator, "p1", "w1", None, "msg_1", "worker");
    assert!(
        brief.contains("no assigned base for open task(s) task_a"),
        "the baseless open task is not named as unknown: {brief:?}"
    );
    assert!(
        brief.contains("Look at"),
        "no look-first instruction: {brief:?}"
    );
}

/// A worker whose task names no base anywhere cannot be ranged: unknown,
/// never none.
#[test]
fn break_worker_missing_base_is_unknown() {
    let rig = rig("", "");
    seed(
        &rig,
        "agents",
        "w1",
        vec![
            ("projectId", text("p1")),
            (
                "worktree",
                text(if cfg!(windows) {
                    r"C:\break-seat"
                } else {
                    "/tmp/break-seat"
                }),
            ),
        ],
    );
    seed(
        &rig,
        "tasks",
        "task_a",
        vec![
            ("projectId", text("p1")),
            ("assignee", text("w1")),
            ("state", text("IN_PROGRESS")),
        ],
    );
    let brief = super::retry_brief::brief_for_turn(
        &rig.coordinator,
        "p1",
        "w1",
        Some("task_a"),
        "msg_1",
        "worker",
    );
    assert!(
        brief.contains("task task_a names no assigned base"),
        "the missing base is not told as unknown: {brief:?}"
    );
    assert!(
        brief.contains("Look at"),
        "no look-first instruction: {brief:?}"
    );
}

/// An unknown read never wipes what was briefed before: the range stays as
/// it stands, and the brief says unknown.
#[test]
fn break_brief_memory_survives_unknown_read() {
    let base = "base00000000000000000000000000000000000000";
    let seat_rig = rig(&commit_line(0), "");
    seed_seat(&seat_rig, "w1", "task_a", base);
    let first = super::retry_brief::brief_for_turn(
        &seat_rig.coordinator,
        "p1",
        "w1",
        Some("task_a"),
        "msg_1",
        "worker",
    );
    assert!(first.contains("RETRY-COMMIT:"), "control failed: {first:?}");
    assert_eq!(
        brief_range(&seat_rig.store, "w1", "task_a"),
        Some((base.to_string(), format!("{:040x}", 1))),
        "the first brief did not remember its range"
    );
    // The next turn cannot read the log at all.
    let mut later = rig_opts("", "", true, false, None, &[]);
    reshare(&mut later, &seat_rig.store);
    let second = super::retry_brief::brief_for_turn(
        &later.coordinator,
        "p1",
        "w1",
        Some("task_a"),
        "msg_2",
        "worker",
    );
    assert!(
        second.contains("unknown:"),
        "the unreadable range is not told as unknown: {second:?}"
    );
    assert_eq!(
        brief_range(&seat_rig.store, "w1", "task_a"),
        Some((base.to_string(), format!("{:040x}", 1))),
        "the unknown read wiped the earlier range"
    );
}

/// An empty read never wipes what was briefed before either: with other
/// work still on the seat, the earlier range stays as it stands.
#[test]
fn break_brief_memory_survives_empty_read() {
    let base = "base00000000000000000000000000000000000000";
    let seat_rig = rig(&commit_line(0), "");
    seed_seat(&seat_rig, "w1", "task_a", base);
    let first = super::retry_brief::brief_for_turn(
        &seat_rig.coordinator,
        "p1",
        "w1",
        Some("task_a"),
        "msg_1",
        "worker",
    );
    assert!(first.contains("RETRY-COMMIT:"), "control failed: {first:?}");
    // The next turn sees no commits but dirty files: the brief is about the
    // files, and the earlier commit range stays remembered.
    let mut later = rig("", " M dirty.txt");
    reshare(&mut later, &seat_rig.store);
    let second = super::retry_brief::brief_for_turn(
        &later.coordinator,
        "p1",
        "w1",
        Some("task_a"),
        "msg_2",
        "worker",
    );
    assert!(
        second.contains("RETRY-UNCOMMITTED:"),
        "the dirty files are not briefed: {second:?}"
    );
    assert_eq!(
        brief_range(&seat_rig.store, "w1", "task_a"),
        Some((base.to_string(), format!("{:040x}", 1))),
        "the empty read wiped the earlier range"
    );
}

/// A new brief that names fresh own commits but cannot read the earlier
/// ref keeps the earlier range it was told before.
#[test]
fn break_brief_memory_keeps_earlier_when_ref_goes_bad() {
    let base = "base00000000000000000000000000000000000000";
    let head = "c000000000000000000000000000000000000001";
    let tip = "d000000000000000000000000000000000000002";
    let name = "refs/wefton/earlier/deadbeef";
    let seat_rig = rig_rev(&commit_line(0), "", &[("HEAD", head), (name, tip)]);
    seed_seat(&seat_rig, "w1", "task_a", base);
    note_moved(&seat_rig.store, "w1", "task_a", name);
    let first = super::retry_brief::brief_for_turn(
        &seat_rig.coordinator,
        "p1",
        "w1",
        Some("task_a"),
        "msg_1",
        "worker",
    );
    assert!(
        first.contains("RETRY-EARLIER:"),
        "control failed: {first:?}"
    );
    assert_eq!(
        brief_earlier(&seat_rig.store, "w1", "task_a"),
        vec![(name.to_string(), head.to_string(), tip.to_string())],
        "the first brief did not remember its earlier range"
    );
    // The note now names an unsafe ref: the earlier read is unknown, but
    // the earlier range stays remembered while the own range is re-briefed.
    note_moved(&seat_rig.store, "w1", "task_a", "-bad");
    let mut later = rig_rev(&commit_line(0), "", &[("HEAD", head), (name, tip)]);
    reshare(&mut later, &seat_rig.store);
    let second = super::retry_brief::brief_for_turn(
        &later.coordinator,
        "p1",
        "w1",
        Some("task_a"),
        "msg_2",
        "worker",
    );
    assert!(
        second.contains("Earlier commits: unknown:"),
        "the unreadable earlier ref is not told as unknown: {second:?}"
    );
    assert_eq!(
        brief_earlier(&seat_rig.store, "w1", "task_a"),
        vec![(name.to_string(), head.to_string(), tip.to_string())],
        "the unknown earlier read wiped the earlier range"
    );
    assert_eq!(
        brief_range(&seat_rig.store, "w1", "task_a"),
        Some((base.to_string(), format!("{:040x}", 1))),
        "the own range was lost with it"
    );
}

/// A new brief that names fresh earlier commits but cannot range the own
/// commits keeps the own range it was told before.
#[test]
fn break_brief_memory_keeps_own_when_base_goes_bad() {
    let base = "base00000000000000000000000000000000000000";
    let head = "c000000000000000000000000000000000000001";
    let tip = "d000000000000000000000000000000000000002";
    let name = "refs/wefton/earlier/deadbeef";
    let seat_rig = rig(&commit_line(0), "");
    seed_seat(&seat_rig, "w1", "task_a", base);
    let first = super::retry_brief::brief_for_turn(
        &seat_rig.coordinator,
        "p1",
        "w1",
        Some("task_a"),
        "msg_1",
        "worker",
    );
    assert!(first.contains("RETRY-COMMIT:"), "control failed: {first:?}");
    // The base turns unsafe while an earlier note arrives: the own read is
    // unknown, the earlier read is new, and the own range stays remembered.
    rebase_task(&seat_rig.store, "task_a", "-bad");
    note_moved(&seat_rig.store, "w1", "task_a", name);
    let mut later = rig_rev(&commit_line(0), "", &[("HEAD", head), (name, tip)]);
    reshare(&mut later, &seat_rig.store);
    let second = super::retry_brief::brief_for_turn(
        &later.coordinator,
        "p1",
        "w1",
        Some("task_a"),
        "msg_2",
        "worker",
    );
    assert!(
        second.contains("unsafe base rejected"),
        "the unsafe base is not told as unknown: {second:?}"
    );
    assert!(
        second.contains("RETRY-EARLIER:"),
        "the new earlier commits are not briefed: {second:?}"
    );
    assert_eq!(
        brief_range(&seat_rig.store, "w1", "task_a"),
        Some((base.to_string(), format!("{:040x}", 1))),
        "the new earlier range wiped the own range"
    );
    assert_eq!(
        brief_earlier(&seat_rig.store, "w1", "task_a"),
        vec![(name.to_string(), head.to_string(), tip.to_string())],
        "the new earlier range was not remembered"
    );
}

/// Beyond the listing limit the count is exact (`rev-list --count`), never
/// "possibly more".
#[test]
fn break_count_beyond_limit_is_exact() {
    let log = (0..401).map(commit_line).collect::<Vec<_>>().join("\n");
    let rig = rig_count(&log, "", 1251);
    seed_seat(
        &rig,
        "w1",
        "task_a",
        "base00000000000000000000000000000000000000",
    );
    let brief = super::retry_brief::brief_for_turn(
        &rig.coordinator,
        "p1",
        "w1",
        Some("task_a"),
        "msg_1",
        "worker",
    );
    assert!(
        brief.contains("(+1231 more commit(s) since the assigned base;"),
        "the count beyond the limit is not exact: {brief:?}"
    );
    assert!(
        !brief.contains("possibly more"),
        "the exact count still hedges: {brief:?}"
    );
}

/// The taskless union over two bases counts exactly too.
#[test]
fn break_taskless_union_count_is_exact() {
    let log = (0..401).map(commit_line).collect::<Vec<_>>().join("\n");
    let rig = rig_count(&log, "", 500);
    seed(
        &rig,
        "agents",
        "w1",
        vec![
            ("projectId", text("p1")),
            (
                "worktree",
                text(if cfg!(windows) {
                    r"C:\break-seat"
                } else {
                    "/tmp/break-seat"
                }),
            ),
        ],
    );
    for (task, base) in [
        ("task_a", "a000000000000000000000000000000000000000"),
        ("task_b", "b000000000000000000000000000000000000000"),
    ] {
        seed(
            &rig,
            "tasks",
            task,
            vec![
                ("projectId", text("p1")),
                ("assignee", text("w1")),
                ("assignedBase", text(base)),
                ("state", text("IN_PROGRESS")),
            ],
        );
    }
    let brief =
        super::retry_brief::brief_for_turn(&rig.coordinator, "p1", "w1", None, "msg_1", "worker");
    assert!(
        brief.contains("(+480 more seat commit(s) across 2 bases):"),
        "the union count is not exact: {brief:?}"
    );
    assert!(
        !brief.contains("possibly more"),
        "the exact union count still hedges: {brief:?}"
    );
}

fn real_git(dir: &std::path::Path, args: &[&str]) -> String {
    wefton_testkit::git::run(dir, args)
}

/// A main checkout with two linked worktrees: the project record names one, a seat works in
/// the other. Returns the temp root, the project worktree and the seat worktree.
fn linked_project() -> (
    wefton_testkit::TempDir,
    std::path::PathBuf,
    std::path::PathBuf,
) {
    let root = wefton_testkit::TempDir::new("wefton r8 linked sessions");
    let main = root.join("main");
    wefton_testkit::git::write_file(&main.join(".keep"), b"");
    real_git(&main, &["init", "-q", "-b", "main"]);
    wefton_testkit::git::write_file(&main.join("base.txt"), b"base\n");
    real_git(&main, &["add", "-A"]);
    real_git(&main, &["commit", "-qm", "base"]);
    let project = root.join("project");
    real_git(
        &main,
        &[
            "worktree",
            "add",
            project.to_str().unwrap(),
            "-b",
            "project",
        ],
    );
    let seat = root.join("seat");
    real_git(
        &main,
        &["worktree", "add", seat.to_str().unwrap(), "-b", "agent"],
    );
    (root, project, seat)
}

fn rig_real_git() -> Rig {
    let mut rig = rig("", "");
    rig.coordinator._git_run = Arc::new(wefton_process::worktree_git::GitRunAdapter);
    rig
}

/// R8 retry brief: the project is a linked worktree, and the brief builder with real git
/// names the seat's leftover commit.
#[test]
fn break_linked_project_brief_names_leftover_commit() {
    let (root, project, seat) = linked_project();
    let base = real_git(&seat, &["rev-parse", "HEAD"]);
    wefton_testkit::git::write_file(&seat.join("work.txt"), b"work\n");
    real_git(&seat, &["add", "-A"]);
    real_git(&seat, &["commit", "-qm", "work"]);
    let leftover = real_git(&seat, &["rev-parse", "HEAD"]);
    assert_ne!(base, leftover);

    let rig = rig_real_git();
    // The row the person's open would have stored for this linked worktree.
    let common = root.join("main/.git").canonicalize().unwrap();
    let (dev, ino) = wefton_foundation::git_repo::VerifiedGitFolder::file_id(&common).unwrap();
    let stored = wefton_foundation::git_repo::VerifiedGitFolder::new(common, dev, ino);
    seed(
        &rig,
        "projects",
        "p1",
        vec![
            ("repo", text(project.to_str().unwrap())),
            (
                wefton_foundation::git_repo::VERIFIED_GIT_FOLDER_FIELD,
                stored.json(),
            ),
        ],
    );
    seed(
        &rig,
        "agents",
        "w1",
        vec![
            ("projectId", text("p1")),
            ("worktree", text(seat.to_str().unwrap())),
            ("base", text(&base)),
        ],
    );
    seed(
        &rig,
        "tasks",
        "task_a",
        vec![
            ("projectId", text("p1")),
            ("assignee", text("w1")),
            ("assignedBase", text(&base)),
            ("state", text("IN_PROGRESS")),
        ],
    );
    let brief = super::retry_brief::brief_for_turn(
        &rig.coordinator,
        "p1",
        "w1",
        Some("task_a"),
        "msg_1",
        "worker",
    );
    assert!(
        brief.contains(&format!("RETRY-COMMIT: {leftover}")),
        "the leftover commit is not named: {brief:?}"
    );
}

/// R8 session callers: the seat value built from the project record runs real git on a
/// linked seat, with the exact commands of the terminal notice (status), the continuation
/// state (log, status, diff), the brief-commit check (merge-base) and the role-pack notice
/// (rev-parse at the project).
#[test]
// gitrepo-reviewed: break_linked_seat_value_runs_session_git_commands
fn break_linked_seat_value_runs_session_git_commands() {
    let (root, project, seat) = linked_project();
    let base = real_git(&seat, &["rev-parse", "HEAD"]);
    wefton_testkit::git::write_file(&seat.join("changed.txt"), b"changed\n");

    let rig = rig_real_git();
    // The row the person's open would have stored for this linked worktree.
    let common = root.join("main/.git").canonicalize().unwrap();
    let (dev, ino) = wefton_foundation::git_repo::VerifiedGitFolder::file_id(&common).unwrap();
    let stored = wefton_foundation::git_repo::VerifiedGitFolder::new(common, dev, ino);
    seed(
        &rig,
        "projects",
        "p1",
        vec![
            ("repo", text(project.to_str().unwrap())),
            (
                wefton_foundation::git_repo::VERIFIED_GIT_FOLDER_FIELD,
                stored.json(),
            ),
        ],
    );
    let whose = super::seat_repo_for(&rig.coordinator, "p1", &seat);
    let git = rig.coordinator._git_run.clone();
    let env = rig.coordinator._child_env.clone();
    let run =
        |folder: &std::path::Path, args: &[&str], whose: &wefton_foundation::git_repo::GitRepo| {
            let argv: Vec<String> = args.iter().map(|arg| (*arg).to_string()).collect();
            git.run_git(folder, &argv, &env, None, whose)
                .expect("git runs on the linked seat")
        };
    // The terminal notice lists the changed file.
    let status = run(
        &seat,
        &[
            "-c",
            "core.quotePath=false",
            "status",
            "--porcelain=v1",
            "-z",
        ],
        &whose,
    );
    assert_eq!(status.exit_code, 0);
    assert!(
        String::from_utf8_lossy(&status.stdout).contains("changed.txt"),
        "status names the change"
    );
    // The continuation state reads the log, the status and the diff.
    let log = run(&seat, &["log", "-1", "--format=%H %s"], &whose);
    assert_eq!(log.exit_code, 0);
    assert!(
        String::from_utf8_lossy(&log.stdout).starts_with(&base),
        "log starts at the seat tip"
    );
    let diff = run(&seat, &["diff", "HEAD", "--no-ext-diff"], &whose);
    assert_eq!(diff.exit_code, 0);
    // The brief-commit check asks ancestry.
    let ancestor = run(
        &seat,
        &["merge-base", "--is-ancestor", &base, "HEAD"],
        &whose,
    );
    assert_eq!(ancestor.exit_code, 0);
    // The role-pack notice reads the project's head.
    let project_whose = wefton_foundation::git_repo::GitRepo::project_record(&stored);
    let head = run(&project, &["rev-parse", "HEAD"], &project_whose);
    assert_eq!(head.exit_code, 0);
    assert_eq!(String::from_utf8_lossy(&head.stdout).trim(), base);
}

#[test]
fn session_skills_keeps_order_and_separates_roles() {
    use super::session_skills::{TurnSkills, task_selection};
    let store = MemStore::default();
    let row = |id: &str, role: &str| InsertRecord {
        id: id.into(),
        fields: [
            ("description".into(), text("original task")),
            ("folder".into(), text("/skills/test")),
            ("hash".into(), text("hash")),
            ("role".into(), text(role)),
            ("approvedBy".into(), text("leader")),
        ]
        .into(),
    };
    store.insert("skills", &row("alpha", "worker")).unwrap();
    store.insert("skills", &row("beta", "worker")).unwrap();
    store.insert("skills", &row("review", "reviewer")).unwrap();
    store
        .insert(
            "tasks",
            &InsertRecord {
                id: "task".into(),
                fields: [("description".into(), text("original task"))].into(),
            },
        )
        .unwrap();
    let mut turn = TurnSkills {
        project: "p".into(),
        role: "worker".into(),
        brief: "original task".into(),
        named: vec![],
        task: Some("task".into()),
        top: 8,
        at_ms: 0,
        conversation: None,
    };
    // The seat has verified these automatic picks for the task's brief.
    let picks = |role: &str| {
        let skills: Vec<_> = wefton_skills::approved(&store)
            .unwrap()
            .into_iter()
            .filter(|skill| skill.role.as_deref() == Some(role))
            .collect();
        wefton_skills::search(&skills, "original task")
            .into_iter()
            .map(|hit| hit.skill.id)
            .collect::<Vec<_>>()
    };
    let first = task_selection(&store, "task", &turn, Some(&picks("worker"))).unwrap();
    assert_eq!(first, ["alpha", "beta"]);
    store.insert("skills", &row("gamma", "worker")).unwrap();
    turn.brief = "unrelated rework".into();
    assert_eq!(task_selection(&store, "task", &turn, None).unwrap(), first);
    turn.role = "reviewer".into();
    assert_eq!(
        task_selection(&store, "task", &turn, Some(&picks("reviewer")))
            .unwrap_err()
            .code,
        ErrorCode::Conflict,
    );
    turn.brief = "original task".into();
    assert_eq!(
        task_selection(&store, "task", &turn, Some(&picks("reviewer"))).unwrap(),
        ["review"]
    );
    turn.role = "worker".into();
    store.delete("task-skill-choices", "task", None).unwrap();
    store
        .update("tasks", "task", None, &mut |record| {
            record.fields.insert(
                "skills".into(),
                JsonValue::Array(vec![text("gamma"), text("alpha")]),
            );
            Ok(None)
        })
        .unwrap();
    assert_eq!(
        task_selection(&store, "task", &turn, None).unwrap(),
        ["gamma", "alpha"]
    );
}

#[test]
fn read_fault_earlier_verdict_is_not_silently_absent() {
    let rig = rig("", "");
    seed(
        &rig,
        "messages",
        "review_1",
        vec![(
            "body",
            JsonValue::Object(BTreeMap::from([("kind".into(), text("review_request"))])),
        )],
    );
    rig.store.fail_list_for("turn-intents");
    let brief = super::retry_brief::brief_for_turn(
        &rig.coordinator,
        "p1",
        "rev1",
        None,
        "review_1",
        "reviewer",
    );
    assert!(
        brief.contains("unreadable"),
        "failed verdict read was silently omitted: {brief:?}"
    );
}

#[test]
fn read_fault_kept_reply_is_not_silently_absent() {
    let rig = rig("", "");
    seed_seat(
        &rig,
        "w1",
        "task_a",
        "base00000000000000000000000000000000000000",
    );
    rig.store.fail_list_for("turn-intents");
    let brief = super::retry_brief::brief_for_turn(
        &rig.coordinator,
        "p1",
        "w1",
        Some("task_a"),
        "msg1",
        "worker",
    );
    assert!(
        brief.contains("kept reply is unreadable"),
        "failed kept reply read was silently omitted: {brief:?}"
    );
}

#[test]
fn read_fault_review_chain_is_not_silently_absent() {
    let rig = rig("", "");
    rig.store.fail_get_for("messages", "review_1");
    let brief = super::retry_brief::brief_for_turn(
        &rig.coordinator,
        "p1",
        "rev1",
        None,
        "review_1",
        "reviewer",
    );
    assert!(
        brief.contains("review request is unreadable"),
        "failed review chain read was silently omitted: {brief:?}"
    );
}

#[test]
fn read_fault_waiting_error_is_not_missing() {
    let rig = rig("", "");
    rig.store.fail_get_for("turn-intents", "turn1");
    let result = super::research_report::intent::waiting_error(&rig.coordinator, "p1", "turn1");
    assert!(
        result.is_err(),
        "a failed read must not look like a missing record"
    );
}

#[test]
fn read_fault_review_request_second_read_is_not_absent() {
    let rig = rig("", "");
    seed(
        &rig,
        "messages",
        "review_1",
        vec![(
            "body",
            JsonValue::Object(BTreeMap::from([("kind".into(), text("review_request"))])),
        )],
    );
    *rig.store.fail_second_get.lock().unwrap() = Some(("messages".into(), "review_1".into(), 0));
    let brief = super::retry_brief::brief_for_turn(
        &rig.coordinator,
        "p1",
        "rev1",
        None,
        "review_1",
        "reviewer",
    );
    assert!(
        brief.contains("review request is unreadable"),
        "second read failure was omitted: {brief:?}"
    );
}

#[test]
fn read_fault_project_store_is_not_empty_brief() {
    let rig = rig("", "");
    *rig.store.fail_project.lock().unwrap() = true;
    for (role, task) in [
        ("worker", Some("task_a")),
        ("worker", None),
        ("reviewer", None),
        ("researcher", None),
    ] {
        let brief =
            super::retry_brief::brief_for_turn(&rig.coordinator, "p1", "a1", task, "m1", role);
        assert!(
            brief.contains("project store is unreadable"),
            "{role}: {brief:?}"
        );
    }
}

#[test]
fn read_fault_earlier_verdict_misses_is_not_absent() {
    let rig = rig("", "");
    seed(
        &rig,
        "messages",
        "review_1",
        vec![(
            "body",
            JsonValue::Object(BTreeMap::from([("kind".into(), text("review_request"))])),
        )],
    );
    *rig.store.fail_second_get.lock().unwrap() =
        Some(("verdict-attempts".into(), "review_1".into(), 0));
    let brief = super::retry_brief::brief_for_turn(
        &rig.coordinator,
        "p1",
        "rev1",
        None,
        "review_1",
        "reviewer",
    );
    assert!(
        brief.contains("verdict attempt is unreadable"),
        "failed verdict attempt read was omitted: {brief:?}"
    );
}

#[test]
fn read_fault_review_chain_limit_is_not_an_empty_brief() {
    let rig = rig("", "");
    for index in 0..9 {
        seed(
            &rig,
            "messages",
            &format!("review_{index}"),
            vec![
                (
                    "body",
                    JsonValue::Object(BTreeMap::from([(
                        "kind".into(),
                        text("verdict_correction"),
                    )])),
                ),
                ("project_id", text("p1")),
                ("to", text("rev1")),
                ("correlation_id", text(&format!("review_{}", index + 1))),
            ],
        );
    }
    let brief = super::retry_brief::brief_for_turn(
        &rig.coordinator,
        "p1",
        "rev1",
        None,
        "review_0",
        "reviewer",
    );
    assert!(
        brief.contains("chain exceeds its limit"),
        "bounded chain was silently truncated: {brief:?}"
    );
}

#[test]
fn read_fault_steer_waiting_does_not_enter_prompt() {
    let rig = rig("", "");
    seed(
        &rig,
        "messages",
        "work",
        vec![
            ("project_id", text("p1")),
            ("task_id", text("t1")),
            ("to", text("w1")),
        ],
    );
    seed(
        &rig,
        "messages",
        "steer",
        vec![
            ("project_id", text("p1")),
            ("task_id", text("t1")),
            ("to", text("w1")),
            ("delivery_state", text("QUEUED")),
            (
                "body",
                JsonValue::Object(BTreeMap::from([
                    ("kind".into(), text("steer")),
                    ("text".into(), text("do it")),
                ])),
            ),
        ],
    );
    rig.store.fail_get_for("messages", "steer");
    assert!(super::steer::waiting_for_task(&rig.store, "w1", "work").is_err());
}

#[test]
fn read_fault_steer_carried_is_not_empty_ownership() {
    let rig = rig("", "");
    rig.store.fail_get_for("messages", "steer");
    let waiting = vec![("steer".to_string(), "do it".to_string())];
    assert!(super::steer::named_waiting(&rig.store, &waiting).is_err());
}

#[test]
fn read_fault_host_open_task_count_is_not_zero() {
    let rig = rig("", "");
    rig.store.fail_list_for("tasks");
    assert!(super::host_turn::open_task_count(&rig.store, "p1", "w1").is_err());
}

#[test]
fn intent_holdings_caps_open_tasks() {
    let rig = rig("", "");
    for id in 0..513 {
        seed(
            &rig,
            "tasks",
            &format!("task-{id}"),
            vec![("assignee", text("w1")), ("state", text("ASSIGNED"))],
        );
    }
    let (held, truncated) = super::research_report::intent::holdings(&rig.store, "w1").unwrap();
    assert_eq!(held.len(), 512);
    assert!(truncated);
}

#[test]
fn read_fault_host_task_description_is_not_absent() {
    let rig = rig("", "");
    rig.store.fail_get_for("tasks", "t1");
    assert!(super::host_turn::task_description(&rig.store, "t1").is_err());
}

#[test]
fn read_fault_host_global_task_lookup_is_not_absent() {
    let rig = rig("", "");
    seed(&rig, "projects", "p1", vec![]);
    rig.store.fail_get_for("tasks", "t1");
    assert!(super::host_turn::task_exists(rig.coordinator._store.as_ref(), "t1").is_err());
    rig.store.fail_list_for("projects");
    assert!(super::host_turn::task_exists(rig.coordinator._store.as_ref(), "t2").is_err());
}

#[test]
fn read_fault_report_notice_task_is_not_missing() {
    let rig = rig("", "");
    rig.store.fail_get_for("messages", "m1");
    assert!(super::research_report::note_task(&rig.coordinator, "p1", "m1", None).is_err());
    rig.store.fail_get_for("tasks", "t1");
    assert!(
        super::research_report::note_task(
            &rig.coordinator,
            "p1",
            "m2",
            wefton_contracts::turn_text::TurnText::from_stored(
                "TASK_REPORT t1 completed".into(),
                Some(false)
            )
            .final_answer()
            .as_ref()
        )
        .is_err()
    );
}

#[test]
fn read_fault_seat_plan_assignee_is_not_absent() {
    let rig = rig("", "");
    rig.store.fail_get_for("tasks", "t1");
    assert!(super::seats_plan::assigned_worker(&rig.store, "t1").is_err());
}

#[test]
fn read_fault_task_skill_selection_is_not_empty() {
    let rig = rig("", "");
    rig.store.fail_get_for("messages", "m1");
    assert!(super::role_pack::selection_from_store(&rig.store, None, Some("m1")).is_err());
    rig.store.fail_get_for("tasks", "t1");
    assert!(super::role_pack::selection_from_store(&rig.store, Some("t1"), None).is_err());
}

#[test]
fn read_fault_worker_notice_request_is_not_missing() {
    let rig = rig("", "");
    rig.store.fail_get_for("messages", "m1");
    assert!(
        super::research_report::worker_outcome::request_leftover_notice(&rig.store, "m1").is_err()
    );
}

#[test]
fn read_fault_worker_completion_worktree_is_not_absent() {
    let rig = rig("", "");
    rig.store.fail_get_for("agents", "w1");
    assert!(super::research_report::worker_outcome::worker_worktree(&rig.store, "w1").is_err());
}

#[test]
fn read_fault_report_scope_is_not_zero_tasks() {
    let rig = rig("", "");
    rig.store.fail_list_for("tasks");
    let result = super::research_report::worker_outcome::report_scope(
        &rig.coordinator,
        "p1",
        "w1",
        "t1",
        "TASK_REPORT t1: COMPLETE",
    );
    assert!(result.is_err());
}

#[test]
fn read_fault_terminal_notice_sender_is_not_missing() {
    let rig = rig("", "");
    rig.store.fail_get_for("messages", "m1");
    assert!(super::terminal_notice::request_sender(&rig.coordinator, "p1", "m1").is_err());
    *rig.store.fail_project.lock().unwrap() = true;
    assert!(super::terminal_notice::request_sender(&rig.coordinator, "p1", "m2").is_err());
}

#[test]
fn read_fault_role_pack_task_context_is_not_absent() {
    let rig = rig("", "");
    rig.store.fail_get_for("messages", "m1");
    assert!(super::role_pack::task_context(&rig.store, Some("t1"), Some("m1")).is_err());
    rig.store.fail_get_for("tasks", "t1");
    assert!(super::role_pack::task_context(&rig.store, Some("t1"), None).is_err());
}

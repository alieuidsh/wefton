#![cfg(unix)]

use std::collections::BTreeMap;
use std::fs::{File, FileTimes};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use wefton_feature_ports::agents::{
    AdmittedWorkSummary, AgentLockHandle, AgentLockRequest, AgentRosterEntry, AgentService,
    RetireRequest, SpawnRequest,
};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_host_state::fs_boundary::{HostFilesystemAdapter, host_filesystem_adapter};
use wefton_maintenance::ops_retention_data::{
    DataRetentionRequest, DataRetentionResult, prune_data_dir,
};
use wefton_state_ports::audit::{
    AuditArchiveRequest, AuditArchiveResult, AuditPort, AuditRecord, AuditVerification,
    AuditVerifyOptions, SanitizedAuditEvent,
};
use wefton_state_ports::credentials::{CredentialLease, CredentialPort, CredentialReference};
use wefton_state_ports::filesystem::FilesystemPort;
use wefton_state_ports::store::{
    AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, InsertRecord, LockOptions,
    StatePorts, StorePort, StoredRecord, VersionedPatch,
};
use wefton_storage::st_store::{FileStore, FileStoreOptions, open_file_store};

const DAY: Duration = Duration::from_secs(86_400);

struct TempData {
    tmp: tempfile::TempDir,
    data: PathBuf,
}

impl TempData {
    fn fresh() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        Self { tmp, data }
    }
}

struct MemStore {
    reply_marks: FileStore,
    retirements: FileStore,
    projects: Vec<StoredRecord>,
    before_project_lock: Option<Box<dyn Fn() + Send + Sync>>,
}

struct NoLock;

struct SweepTimer(Instant);

impl wefton_state_ports::store::reservation::Timer for SweepTimer {
    fn elapsed(&self) -> Duration {
        self.0.elapsed()
    }

    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

impl AdvisoryLock for NoLock {
    fn touch(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

fn reply_marks(data: &Path) -> FileStore {
    open_file_store(FileStoreOptions {
        dir: data.into(),
        lock_timeout: Duration::from_secs(1),
        max_cache_bytes: 0,
    })
}

impl StorePort for MemStore {
    fn reservation_timer(
        &self,
    ) -> Option<std::sync::Arc<dyn wefton_state_ports::store::reservation::Timer>> {
        Some(std::sync::Arc::new(SweepTimer(Instant::now())))
    }
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        if collection == "retention-removal" {
            return self.retirements.get(collection, id);
        }
        if collection == "reply-retention" {
            return self.reply_marks.get(collection, id);
        }
        if collection == "projects" {
            return Ok(self.projects.iter().find(|record| record.id == id).cloned());
        }
        Ok(None)
    }
    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        if collection == "projects" {
            return Ok(self
                .projects
                .iter()
                .filter(|record| predicate(record))
                .cloned()
                .collect());
        }
        Ok(Vec::new())
    }
    fn insert(
        &self,
        collection: &str,
        record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        if collection == "retention-removal" {
            return self.retirements.insert(collection, record);
        }
        if collection == "reply-retention" {
            return self.reply_marks.insert(collection, record);
        }
        Err(fixture_error())
    }
    fn update(
        &self,
        collection: &str,
        id: &str,
        expected: Option<u64>,
        mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        if collection == "reply-retention" {
            return self.reply_marks.update(collection, id, expected, mutator);
        }
        Err(fixture_error())
    }
    fn update_many(
        &self,
        _collection: &str,
        _patches: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        Err(fixture_error())
    }
    fn delete(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        if collection == "retention-removal" {
            return self.retirements.delete(collection, id, expected_version);
        }
        Err(fixture_error())
    }
    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        Err(fixture_error())
    }
    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        Err(fixture_error())
    }
    fn commit_audited(
        &self,
        _changes: &[AuditedChange],
        _obligations: &[AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        Err(fixture_error())
    }
    fn acquire_file_lock(
        &self,
        lock_file: &Path,
        _options: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        if lock_file == Path::new("locks/project-p.lock")
            && let Some(before) = &self.before_project_lock
        {
            before();
        }
        Ok(Box::new(NoLock))
    }
}

struct NoAudit;

impl AuditPort for NoAudit {
    fn read_tail(
        &self,
        _limit: usize,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        Err(fixture_error())
    }
    fn read_since(
        &self,
        _after_seq: u64,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        Err(fixture_error())
    }
    fn append(
        &self,
        _event: &SanitizedAuditEvent,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditRecord, WeftonError> {
        Err(fixture_error())
    }
    fn verify(
        &self,
        _options: &AuditVerifyOptions,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditVerification, WeftonError> {
        Err(fixture_error())
    }
    fn archive(
        &self,
        _request: &AuditArchiveRequest,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditArchiveResult, WeftonError> {
        Err(fixture_error())
    }
}

struct NoAgents;

impl AgentService for NoAgents {
    fn roster(&self, _project_id: &str) -> Result<Vec<AgentRosterEntry>, WeftonError> {
        Err(fixture_error())
    }
    fn current_leader(&self, _project_id: &str) -> Result<Option<String>, WeftonError> {
        Err(fixture_error())
    }
    fn admitted_work(&self, _project_id: &str) -> Result<Vec<AdmittedWorkSummary>, WeftonError> {
        Err(fixture_error())
    }
    fn bindings(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_contracts::usage_records::UsageBinding>, WeftonError> {
        Err(fixture_error())
    }
    fn capabilities(
        &self,
        _runtime_id: &str,
    ) -> Result<Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>, WeftonError> {
        Err(fixture_error())
    }
    fn wait_agent_lock(
        &self,
        _request: &AgentLockRequest,
        _wait: Duration,
    ) -> Result<Box<dyn AgentLockHandle>, WeftonError> {
        Err(fixture_error())
    }
    fn get_agent(&self, _agent_id: &str) -> Result<JsonValue, WeftonError> {
        Err(fixture_error())
    }
    fn resolve_agent_id(
        &self,
        _reference: &str,
        _project_id: Option<&str>,
    ) -> Result<String, WeftonError> {
        Err(fixture_error())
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
    fn spawn_agent(&self, _request: &SpawnRequest) -> Result<JsonValue, WeftonError> {
        Err(fixture_error())
    }
    fn retire_agent(&self, _request: &RetireRequest) -> Result<Vec<JsonValue>, WeftonError> {
        Err(fixture_error())
    }
    fn get_agent_refs(&self, _agent_id: &str) -> Result<Vec<JsonValue>, WeftonError> {
        Err(fixture_error())
    }
    fn inspect_agent(&self, _agent_id: &str, _limit: u32) -> Result<JsonValue, WeftonError> {
        Err(fixture_error())
    }
    fn leader_status(&self, _project_id: &str) -> Result<JsonValue, WeftonError> {
        Err(fixture_error())
    }
    fn transfer_leadership(
        &self,
        _project_id: &str,
        _actor: &str,
        _target_agent_id: &str,
        _expected_epoch: u64,
    ) -> Result<JsonValue, WeftonError> {
        Err(fixture_error())
    }
    fn insights_for(
        &self,
        _project_id: &str,
        _actor: &str,
        _since: Option<&str>,
        _group_by: &[String],
        _min_sample: u64,
    ) -> Result<JsonValue, WeftonError> {
        Err(fixture_error())
    }
    fn say_agent(
        &self,
        _request: &wefton_feature_ports::messages::SayRequest,
    ) -> Result<JsonValue, WeftonError> {
        Err(fixture_error())
    }
    fn ask_agent(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<JsonValue, WeftonError> {
        Err(fixture_error())
    }
    fn begin_ask(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<JsonValue, WeftonError> {
        Err(fixture_error())
    }
    fn wait_run(&self, _run_id: &str, _timeout: Duration) -> Result<JsonValue, WeftonError> {
        Err(fixture_error())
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
        Err(fixture_error())
    }
    fn request_status(
        &self,
        _project_id: &str,
        _request_message_id: &str,
    ) -> Result<JsonValue, WeftonError> {
        Err(fixture_error())
    }
    fn runner_status(&self, _project_id: &str, _actor: &str) -> Result<JsonValue, WeftonError> {
        Err(fixture_error())
    }
    fn active_worktree_count(&self, _project_id: &str) -> Result<usize, WeftonError> {
        Err(fixture_error())
    }
}

struct NoCreds;

impl CredentialPort for NoCreds {
    fn save(
        &self,
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
        _value: &[u8],
    ) -> Result<DurableCommit<CredentialReference>, WeftonError> {
        Err(fixture_error())
    }
    fn acquire(
        &self,
        _reference: &CredentialReference,
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
    ) -> Result<Box<dyn CredentialLease>, WeftonError> {
        Err(fixture_error())
    }
}

struct RealState {
    fs: HostFilesystemAdapter,
    store: MemStore,
    audit: NoAudit,
    creds: NoCreds,
}

impl StatePorts for RealState {
    fn store(&self) -> &dyn StorePort {
        &self.store
    }
    fn audit(&self) -> &dyn AuditPort {
        &self.audit
    }
    fn filesystem(&self) -> &dyn FilesystemPort {
        &self.fs
    }
    fn credentials(&self) -> &dyn CredentialPort {
        &self.creds
    }
    fn project_store(&self, _project_id: &str) -> Result<&dyn StorePort, WeftonError> {
        Ok(&self.store)
    }
}

fn fixture_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "real-fs retention fixture is unused".into(),
        details: BTreeMap::new(),
    }
}

fn policy_with(
    reports_days: u64,
    reports_max_mb: u64,
    retained_days: u64,
    retained_max_mb: u64,
) -> JsonValue {
    let number = |value: u64| JsonValue::Number(JsonNumber::Unsigned(value));
    let retention = BTreeMap::from([
        ("run_log_days".to_string(), number(14)),
        ("temp_days".to_string(), number(7)),
        ("reports_days".to_string(), number(reports_days)),
        ("reports_max_mb".to_string(), number(reports_max_mb)),
        (
            "review_copies_retained_days".to_string(),
            number(retained_days),
        ),
        (
            "review_copies_retained_max_mb".to_string(),
            number(retained_max_mb),
        ),
    ]);
    let limits = BTreeMap::from([("retention".to_string(), JsonValue::Object(retention))]);
    JsonValue::Object(BTreeMap::from([(
        "limits".to_string(),
        JsonValue::Object(limits),
    )]))
}

fn write_file(path: &Path, bytes: usize) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, vec![b'x'; bytes]).unwrap();
}

fn age_file(path: &Path, age: Duration) {
    set_modified(path, SystemTime::now() - age);
}

fn future_file(path: &Path, ahead: Duration) {
    set_modified(path, SystemTime::now() + ahead);
}

fn set_modified(path: &Path, modified: SystemTime) {
    File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_times(FileTimes::new().set_modified(modified))
        .unwrap();
}

fn is_link(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .map(|metadata| metadata.file_type().is_symlink())
        .unwrap_or(false)
}

fn run(data: &Path, policy: JsonValue, dry_run: bool, now: SystemTime) -> DataRetentionResult {
    run_as(data, "p", policy, dry_run, now, Vec::new())
}

fn project_record(id: &str, policy: JsonValue) -> StoredRecord {
    StoredRecord {
        id: id.into(),
        version: 1,
        fields: BTreeMap::from([
            ("name".into(), JsonValue::String(id.into())),
            ("policy".into(), policy),
        ]),
    }
}

fn run_as(
    data: &Path,
    project_id: &str,
    policy: JsonValue,
    dry_run: bool,
    now: SystemTime,
    projects: Vec<StoredRecord>,
) -> DataRetentionResult {
    let state = RealState {
        fs: host_filesystem_adapter(data).unwrap(),
        store: MemStore {
            reply_marks: reply_marks(data),
            retirements: reply_marks(&data.join("projects").join(project_id)),
            projects,
            before_project_lock: None,
        },
        audit: NoAudit,
        creds: NoCreds,
    };
    run_with_state(&state, data, project_id, policy, dry_run, now)
}

fn run_with_state(
    state: &RealState,
    data: &Path,
    project_id: &str,
    policy: JsonValue,
    dry_run: bool,
    now: SystemTime,
) -> DataRetentionResult {
    let request = DataRetentionRequest {
        data_dir: data.to_path_buf(),
        project: wefton_feature_ports::projects::ProjectRecord {
            id: project_id.into(),
            name: "project".into(),
            repo: None,
            policy,
            created_at: UNIX_EPOCH,
        },
        actor: "human:owner".into(),
        dry_run,
        now,
    };
    prune_data_dir(state, &NoAgents, &request).unwrap()
}

#[test]
fn reports_retention_age_and_size_real() {
    let root = TempData::fresh();
    let project = root.data.join("reports").join("p");
    write_file(&project.join("old1.md"), 20);
    age_file(&project.join("old1.md"), 100 * DAY);
    write_file(&project.join("old2.md"), 20);
    age_file(&project.join("old2.md"), 100 * DAY);
    write_file(&project.join("new.md"), 20);
    write_file(&root.data.join("reports").join("other").join("x.md"), 20);
    write_file(&project.join("notes.txt"), 20);
    write_file(&root.data.join("top.txt"), 20);
    let result = run(
        &root.data,
        policy_with(90, 200, 14, 2048),
        false,
        SystemTime::now(),
    );
    assert_eq!(result.skipped, None);
    assert_eq!(result.counts["reports.pruned"].records, 2);
    assert_eq!(result.counts["reports.kept"].records, 2);
    assert!(!project.join("old1.md").exists());
    assert!(!project.join("old2.md").exists());
    assert!(project.join("new.md").exists());
    assert!(
        root.data
            .join("reports")
            .join("other")
            .join("x.md")
            .exists()
    );
    assert!(project.join("notes.txt").exists());
    assert!(root.data.join("top.txt").exists());

    let root = TempData::fresh();
    let project = root.data.join("reports").join("p");
    write_file(&project.join("a.md"), 600_000);
    age_file(&project.join("a.md"), 3 * DAY);
    write_file(&project.join("b.md"), 600_000);
    age_file(&project.join("b.md"), DAY);
    write_file(&project.join("c.md"), 600_000);
    age_file(&project.join("c.md"), 5 * DAY);
    write_file(&root.data.join("reports").join("other").join("x.md"), 20);
    let result = run(
        &root.data,
        policy_with(90, 1, 14, 2048),
        false,
        SystemTime::now(),
    );
    assert_eq!(result.counts["reports.pruned"].records, 2);
    assert_eq!(result.counts["reports.kept"].records, 2);
    assert!(!project.join("a.md").exists());
    assert!(project.join("b.md").exists());
    assert!(!project.join("c.md").exists());
    assert!(
        root.data
            .join("reports")
            .join("other")
            .join("x.md")
            .exists()
    );

    let root = TempData::fresh();
    let project = root.data.join("reports").join("p");
    write_file(&project.join("old1.md"), 20);
    age_file(&project.join("old1.md"), 100 * DAY);
    write_file(&project.join("old2.md"), 20);
    age_file(&project.join("old2.md"), 100 * DAY);
    let before = std::fs::read(project.join("old1.md")).unwrap();
    let result = run(
        &root.data,
        policy_with(90, 200, 14, 2048),
        true,
        SystemTime::now(),
    );
    assert!(result.dry_run);
    assert_eq!(result.counts["reports.pruned"].records, 2);
    assert_eq!(std::fs::read(project.join("old1.md")).unwrap(), before);
    assert!(project.join("old2.md").exists());
}

#[test]
fn reports_cap_spans_projects_real() {
    let root = TempData::fresh();
    let old = root.data.join("reports").join("pa").join("old.md");
    write_file(&old, 600_000);
    age_file(&old, 10 * DAY);
    let fresh = root.data.join("reports").join("pb").join("new.md");
    write_file(&fresh, 600_000);
    age_file(&fresh, DAY);
    let result = run(
        &root.data,
        policy_with(90, 1, 14, 2048),
        true,
        SystemTime::now(),
    );
    assert!(result.dry_run);
    assert_eq!(result.counts["reports.pruned"].records, 1);
    assert_eq!(result.counts["reports.kept"].records, 1);
    assert!(old.exists());
    assert!(fresh.exists());
    let result = run(
        &root.data,
        policy_with(90, 1, 14, 2048),
        false,
        SystemTime::now(),
    );
    assert_eq!(result.skipped, None);
    assert_eq!(result.counts["reports.pruned"].records, 1);
    assert_eq!(result.counts["reports.kept"].records, 1);
    assert!(!old.exists());
    assert!(fresh.exists());
}

#[test]
fn reports_age_uses_owner_project_policy_real() {
    let root = TempData::fresh();
    let own = root.data.join("reports").join("pa").join("old.md");
    write_file(&own, 20);
    age_file(&own, 2 * DAY);
    let other = root.data.join("reports").join("pb").join("recent.md");
    write_file(&other, 20);
    age_file(&other, 2 * DAY);
    let result = run_as(
        &root.data,
        "pa",
        policy_with(1, 200, 14, 2048),
        false,
        SystemTime::now(),
        vec![project_record("pb", policy_with(7, 200, 14, 2048))],
    );
    assert_eq!(result.skipped, None);
    assert_eq!(result.counts["reports.pruned"].records, 1);
    assert_eq!(result.counts["reports.kept"].records, 1);
    assert!(!own.exists());
    assert!(other.exists());
}

#[test]
fn reports_unknown_owner_exempt_from_age_prune_real() {
    let root = TempData::fresh();
    let own = root.data.join("reports").join("pa").join("old.md");
    write_file(&own, 20);
    age_file(&own, 2 * DAY);
    let other = root.data.join("reports").join("pb").join("recent.md");
    write_file(&other, 20);
    age_file(&other, 2 * DAY);
    let result = run_as(
        &root.data,
        "pa",
        policy_with(1, 200, 14, 2048),
        false,
        SystemTime::now(),
        Vec::new(),
    );
    assert_eq!(result.skipped, None);
    assert_eq!(result.counts["reports.pruned"].records, 1);
    assert_eq!(result.counts["reports.kept"].records, 1);
    assert_eq!(result.counts["reports.unknown_owner"].records, 1);
    assert!(!own.exists());
    assert!(other.exists());

    let root = TempData::fresh();
    let oldest = root.data.join("reports").join("pb").join("oldest.md");
    write_file(&oldest, 600_000);
    age_file(&oldest, 6 * DAY);
    let newest = root.data.join("reports").join("pa").join("newest.md");
    write_file(&newest, 600_000);
    age_file(&newest, DAY / 2);
    let result = run_as(
        &root.data,
        "pa",
        policy_with(1, 1, 14, 2048),
        false,
        SystemTime::now(),
        Vec::new(),
    );
    assert_eq!(result.skipped, None);
    assert_eq!(result.counts["reports.pruned"].records, 1);
    assert_eq!(result.counts["reports.kept"].records, 1);
    assert_eq!(result.counts["reports.unknown_owner"].records, 1);
    assert!(!oldest.exists());
    assert!(newest.exists());
}

#[test]
fn reports_top_level_unknown_owner_real() {
    let root = TempData::fresh();
    println!("data directory: {}", root.data.display());
    let orphan = root.data.join("reports/orphan.md");
    write_file(&orphan, 20);
    age_file(&orphan, 2 * DAY);
    let result = run_as(
        &root.data,
        "pa",
        policy_with(1, 200, 14, 2048),
        false,
        SystemTime::now(),
        Vec::new(),
    );
    assert_eq!(result.counts["reports.pruned"].records, 0);
    assert_eq!(result.counts["reports.unknown_owner"].records, 1);
    assert!(orphan.exists());

    let root = TempData::fresh();
    let orphan = root.data.join("reports/orphan.md");
    let newest = root.data.join("reports/pa/newest.md");
    write_file(&orphan, 600_000);
    write_file(&newest, 600_000);
    age_file(&orphan, 2 * DAY);
    age_file(&newest, DAY / 2);
    let result = run_as(
        &root.data,
        "pa",
        policy_with(1, 1, 14, 2048),
        false,
        SystemTime::now(),
        Vec::new(),
    );
    assert_eq!(result.counts["reports.unknown_owner"].records, 1);
    assert_eq!(result.counts["reports.pruned"].records, 1);
    assert!(!orphan.exists());
    assert!(newest.exists());
}

#[test]
fn reports_cap_oldest_first_across_projects_real() {
    let root = TempData::fresh();
    let oldest = root.data.join("reports").join("pb").join("oldest.md");
    write_file(&oldest, 600_000);
    age_file(&oldest, 6 * DAY);
    let middle = root.data.join("reports").join("pb").join("middle.md");
    write_file(&middle, 600_000);
    age_file(&middle, 3 * DAY);
    let recent = root.data.join("reports").join("pb").join("recent.md");
    write_file(&recent, 600_000);
    age_file(&recent, 2 * DAY);
    let newest = root.data.join("reports").join("pa").join("newest.md");
    write_file(&newest, 600_000);
    age_file(&newest, DAY / 2);
    let result = run_as(
        &root.data,
        "pa",
        policy_with(1, 2, 14, 2048),
        false,
        SystemTime::now(),
        vec![project_record("pb", policy_with(7, 200, 14, 2048))],
    );
    assert_eq!(result.skipped, None);
    assert_eq!(result.counts["reports.pruned"].records, 1);
    assert_eq!(result.counts["reports.kept"].records, 3);
    assert!(!oldest.exists());
    assert!(middle.exists());
    assert!(recent.exists());
    assert!(newest.exists());
}

#[test]
fn retained_review_copies_pruned_real() {
    let root = TempData::fresh();
    let retained = root.data.join("review-copies-retained");
    write_file(&retained.join("c1").join("f.bin"), 50);
    age_file(&retained.join("c1").join("f.bin"), 30 * DAY);
    write_file(&retained.join("old.bin"), 50);
    age_file(&retained.join("old.bin"), 30 * DAY);
    write_file(&root.data.join("reports").join("p").join("victim.md"), 30);
    age_file(
        &root.data.join("reports").join("p").join("victim.md"),
        100 * DAY,
    );
    write_file(&root.data.join("top.txt"), 20);
    let result = run(
        &root.data,
        policy_with(90, 200, 14, 2048),
        false,
        SystemTime::now() + 30 * DAY,
    );
    assert_eq!(result.skipped, None);
    assert_eq!(result.counts["review_copies_retained.pruned"].records, 2);
    assert_eq!(result.counts["review_copies_retained.kept"].records, 0);
    assert_eq!(result.counts["reports.pruned"].records, 1);
    assert!(!retained.join("c1").exists());
    assert!(!retained.join("old.bin").exists());
    assert!(
        !root
            .data
            .join("reports")
            .join("p")
            .join("victim.md")
            .exists()
    );
    assert!(root.data.join("top.txt").exists());

    let root = TempData::fresh();
    let retained = root.data.join("review-copies-retained");
    write_file(&retained.join("c1").join("f.bin"), 50);
    write_file(&retained.join("old.bin"), 50);
    let result = run(
        &root.data,
        policy_with(90, 200, 14, 2048),
        false,
        SystemTime::now() + 2 * DAY,
    );
    assert_eq!(result.counts["review_copies_retained.pruned"].records, 0);
    assert_eq!(result.counts["review_copies_retained.kept"].records, 2);
    assert!(retained.join("c1").join("f.bin").exists());
    assert!(retained.join("old.bin").exists());

    let root = TempData::fresh();
    let retained = root.data.join("review-copies-retained");
    write_file(&retained.join("zzz").join("child.bin"), 600_000);
    future_file(&retained.join("zzz").join("child.bin"), 20 * DAY);
    write_file(&retained.join("aaa").join("child.bin"), 600_000);
    future_file(&retained.join("aaa").join("child.bin"), 30 * DAY);
    write_file(&retained.join("mmm").join("child.bin"), 600_000);
    future_file(&retained.join("mmm").join("child.bin"), 40 * DAY);
    let result = run(
        &root.data,
        policy_with(90, 200, 14, 1),
        false,
        SystemTime::now(),
    );
    assert_eq!(result.counts["review_copies_retained.pruned"].records, 2);
    assert_eq!(result.counts["review_copies_retained.kept"].records, 1);
    assert!(!retained.join("zzz").exists());
    assert!(!retained.join("aaa").exists());
    assert!(retained.join("mmm").join("child.bin").exists());

    let root = TempData::fresh();
    let retained = root.data.join("review-copies-retained");
    write_file(&retained.join("c1").join("f.bin"), 50);
    age_file(&retained.join("c1").join("f.bin"), 30 * DAY);
    write_file(&retained.join("old.bin"), 50);
    age_file(&retained.join("old.bin"), 30 * DAY);
    let result = run(
        &root.data,
        policy_with(90, 200, 14, 2048),
        true,
        SystemTime::now() + 30 * DAY,
    );
    assert!(result.dry_run);
    assert_eq!(result.counts["review_copies_retained.pruned"].records, 2);
    assert_eq!(result.counts["review_copies_retained.kept"].records, 0);
    assert!(retained.join("c1").join("f.bin").exists());
    assert!(retained.join("old.bin").exists());
}

#[test]
fn retention_skips_unreadable_real() {
    let root = TempData::fresh();
    let retained = root.data.join("review-copies-retained");
    write_file(&retained.join("rc1").join("old.bin"), 10);
    age_file(&retained.join("rc1").join("old.bin"), 100 * DAY);
    let blocked = retained.join("rc1").join("fresh_000.bin");
    write_file(&blocked, 2_000_000);
    age_file(&blocked, DAY);
    std::fs::set_permissions(&blocked, std::fs::Permissions::from_mode(0o000)).unwrap();
    if File::open(&blocked).is_ok() {
        eprintln!("SKIP retention_skips_unreadable_real: chmod 000 has no effect for this user");
        return;
    }
    for dry_run in [true, false] {
        let result = run(
            &root.data,
            policy_with(90, 200, 14, 2048),
            dry_run,
            SystemTime::now() + 30 * DAY,
        );
        assert_eq!(result.dry_run, dry_run);
        assert_eq!(result.skipped, None);
        assert_eq!(result.counts["review_copies_retained.pruned"].records, 0);
        assert_eq!(result.counts["review_copies_retained.kept"].records, 1);
        assert!(retained.join("rc1").join("old.bin").exists());
        assert!(retained.join("rc1").join("fresh_000.bin").exists());
    }
}

#[test]
fn retention_skips_symlinks_real() {
    let root = TempData::fresh();
    let external = root.tmp.path().join("external.bin");
    std::fs::write(&external, b"external").unwrap();
    let project = root.data.join("reports").join("p");
    write_file(&project.join("victim.md"), 30);
    age_file(&project.join("victim.md"), 100 * DAY);
    symlink(&external, project.join("link.md")).unwrap();
    let retained = root.data.join("review-copies-retained");
    write_file(&retained.join("rc1").join("real.bin"), 40);
    age_file(&retained.join("rc1").join("real.bin"), 100 * DAY);
    symlink(&external, retained.join("rc1").join("inner-link")).unwrap();
    write_file(&retained.join("rc1").join("sub").join("nested.bin"), 10);
    age_file(
        &retained.join("rc1").join("sub").join("nested.bin"),
        100 * DAY,
    );
    symlink(&external, retained.join("top-link")).unwrap();
    write_file(&root.data.join("top.txt"), 20);
    let result = run(
        &root.data,
        policy_with(90, 200, 14, 2048),
        false,
        SystemTime::now() + 30 * DAY,
    );
    assert_eq!(result.skipped, None);
    assert_eq!(result.counts["reports.pruned"].records, 1);
    assert_eq!(result.counts["reports.kept"].records, 1);
    assert_eq!(result.counts["review_copies_retained.pruned"].records, 1);
    assert_eq!(result.counts["review_copies_retained.kept"].records, 1);
    assert!(!project.join("victim.md").exists());
    assert!(is_link(&project.join("link.md")));
    assert!(!retained.join("rc1").exists());
    assert!(is_link(&retained.join("top-link")));
    assert_eq!(std::fs::read(&external).unwrap(), b"external");
    assert!(root.data.join("top.txt").exists());
}

#[test]
fn reply_evidence_retention_applies_age_and_oldest_first_per_project() {
    let root = TempData::fresh();
    let folder = root.data.join("evidence/p/reply-evidence");
    let oldest = folder.join("reply-expired.txt");
    let older = folder.join("reply-older.txt");
    let newest = folder.join("reply-newest.txt");
    for path in [&oldest, &older, &newest] {
        write_file(path, 600_000);
    }
    age_file(&oldest, 100 * DAY);
    age_file(&older, DAY);
    let other = root
        .data
        .join("evidence/other/reply-evidence/reply-other.txt");
    write_file(&other, 600_000);
    age_file(&other, 100 * DAY);
    let result = run(
        &root.data,
        policy_with(90, 1, 14, 2048),
        false,
        SystemTime::now(),
    );
    assert_eq!(result.counts["reply_evidence.pruned"].records, 2);
    assert_eq!(result.counts["reply_evidence.kept"].records, 1);
    assert!(!oldest.exists() && !older.exists());
    assert!(newest.exists() && other.exists());
}

#[test]
fn reply_evidence_retention_inventories_ten_thousand() {
    let root = TempData::fresh();
    let folder = root.data.join("evidence/p/reply-evidence");
    std::fs::create_dir_all(&folder).unwrap();
    const COUNT: u64 = 10_000;
    const SIZE: u64 = 200;
    for number in 0..COUNT {
        File::create(folder.join(format!("reply-{number:05}.txt")))
            .unwrap()
            .set_len(SIZE)
            .unwrap();
    }
    let result = run(
        &root.data,
        policy_with(90, 1, 14, 2048),
        true,
        SystemTime::now(),
    );
    let cap = 1024 * 1024 / SIZE;
    assert_eq!(result.counts["reply_evidence.kept"].records, cap);
    assert_eq!(result.counts["reply_evidence.pruned"].records, COUNT - cap);
    // This is a dry run: the full inventory must still be present on disk.
    assert_eq!(
        std::fs::read_dir(&folder)
            .unwrap()
            .take(COUNT as usize + 1)
            .count(),
        COUNT as usize
    );
}

#[test]
fn reply_retention_keeps_replacement_with_same_length_and_timestamp() {
    let root = TempData::fresh();
    let path = root
        .data
        .join("evidence/p/reply-evidence/reply-replaced.txt");
    write_file(&path, 3);
    let modified = SystemTime::now() - 100 * DAY;
    set_modified(&path, modified);
    let replacement = root.data.join("replacement.txt");
    std::fs::write(&replacement, b"new").unwrap();
    set_modified(&replacement, modified);
    let destination = path.clone();
    let replaced = std::sync::atomic::AtomicBool::new(false);
    let before = move || {
        assert!(!replaced.swap(true, std::sync::atomic::Ordering::SeqCst));
        std::fs::rename(&replacement, &destination).unwrap();
    };
    let state = RealState {
        fs: host_filesystem_adapter(&root.data).unwrap(),
        store: MemStore {
            reply_marks: reply_marks(&root.data),
            retirements: reply_marks(&root.data.join("projects/p")),
            projects: Vec::new(),
            before_project_lock: Some(Box::new(before)),
        },
        audit: NoAudit,
        creds: NoCreds,
    };
    let result = run_with_state(
        &state,
        &root.data,
        "p",
        policy_with(90, 1, 14, 2048),
        false,
        SystemTime::now(),
    );
    assert_eq!(result.counts["reply_evidence.kept"].records, 1);
    assert_eq!(std::fs::read(path).unwrap(), b"new");
}

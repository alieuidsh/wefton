use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use wefton_contracts::platform_records::{BackendSpawnRequest, BoundedExecRequest};
use wefton_contracts::usage_records::UsageLaunchContext;
use wefton_execution_ports::isolation_backend::{
    BoundedExecResult, IsolationBackend, NetworkApplyResult,
};
use wefton_feature_ports::isolation::{AuthorizedLaunch, EgressPlan, IsolationService, MountPlan};
use wefton_feature_ports::models::{ModelService, SyncRequest};
use wefton_feature_ports::plugins::{ManifestEntry, PluginService, ProbeReport};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_model_rules::model_policy::{
    CatalogEntry, ModelAssignment, ModelAssignments, RoleAssignments,
};
use wefton_models::models_catalog::*;
use wefton_state_ports::audit::{
    AuditArchiveRequest, AuditArchiveResult, AuditPort, AuditRecord, AuditVerification,
    AuditVerifyOptions, SanitizedAuditEvent,
};
use wefton_state_ports::credentials::{CredentialLease, CredentialPort, CredentialReference};
use wefton_state_ports::filesystem::{
    AcquisitionRequest, EntryIdentity, EntryKind, EntryStat, FilesystemBoundary, FilesystemPort,
    LeaseOptions, OwnedEntry, PinnedEntry,
};
use wefton_state_ports::store::{
    AdvisoryLock, DurableCommit, InsertRecord, LockOptions, StatePorts, StorePort, StoredRecord,
    VersionedPatch,
};

type Records = Mutex<BTreeMap<(String, String), (u64, BTreeMap<String, JsonValue>)>>;

#[derive(Default)]
struct World {
    records: Records,
    files: Mutex<BTreeMap<String, Vec<u8>>>,
    exec_calls: Mutex<u32>,
    events: Mutex<Vec<JsonValue>>,
}

struct Ports {
    world: Arc<World>,
}

fn ports() -> Ports {
    Ports {
        world: Arc::new(World::default()),
    }
}

fn unused(what: &str) -> WeftonError {
    let message = format!("fake port: {what} is not used by these tests");
    WeftonError {
        code: ErrorCode::Unsupported,
        message,
        details: BTreeMap::new(),
    }
}

fn not_found(name: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::NotFound,
        message: format!("{name} is absent"),
        details: BTreeMap::new(),
    }
}

impl StatePorts for Ports {
    fn store(&self) -> &dyn StorePort {
        self
    }
    fn audit(&self) -> &dyn AuditPort {
        self
    }
    fn filesystem(&self) -> &dyn FilesystemPort {
        self
    }
    fn credentials(&self) -> &dyn CredentialPort {
        self
    }
    fn project_store(&self, _project_id: &str) -> Result<&dyn StorePort, WeftonError> {
        Ok(self)
    }
}

impl StorePort for Ports {
    #[rustfmt::skip]
    fn commit_audited(&self, _changes: &[wefton_state_ports::store::AuditedChange], _obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<wefton_state_ports::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "audited commit not implemented".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audited_commit_not_implemented".to_string()))]) }) }
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        let key = (collection.to_string(), id.to_string());
        let records = self.world.records.lock().unwrap();
        Ok(records.get(&key).map(|(version, fields)| StoredRecord {
            id: id.to_string(),
            version: *version,
            fields: fields.clone(),
        }))
    }
    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        Ok(self
            .world
            .records
            .lock()
            .unwrap()
            .iter()
            .filter_map(|((kind, id), (version, fields))| {
                let row = StoredRecord {
                    id: id.clone(),
                    version: *version,
                    fields: fields.clone(),
                };
                (kind == collection && predicate(&row)).then_some(row)
            })
            .collect())
    }
    fn insert(
        &self,
        _collection: &str,
        _record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        Err(unused("store insert"))
    }
    fn update(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
        mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        let key = (collection.to_string(), id.to_string());
        let current = self.world.records.lock().unwrap().get(&key).cloned();
        let Some((version, fields)) = current else {
            return Err(not_found(id));
        };
        if expected_version != Some(version) {
            let details = BTreeMap::from([("reason".to_string(), text("model_policy_changed"))]);
            let message = "the model policy changed (reason: model_policy_changed)".to_string();
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message,
                details,
            });
        }
        let mut record = StoredRecord {
            id: id.to_string(),
            version,
            fields,
        };
        mutator(&mut record)?;
        let next = version + 1;
        self.world
            .records
            .lock()
            .unwrap()
            .insert(key, (next, record.fields.clone()));
        Ok(DurableCommit {
            value: StoredRecord {
                id: id.to_string(),
                version: next,
                fields: record.fields,
            },
        })
    }
    fn update_many(
        &self,
        _collection: &str,
        _patches: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        Err(unused("store update_many"))
    }
    fn delete(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        Err(unused("store delete"))
    }
    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        Err(unused("store prune"))
    }
    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        Err(unused("store archive_and_prune"))
    }
    fn acquire_file_lock(
        &self,
        _lock_file: &Path,
        _options: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        Err(unused("store acquire_file_lock"))
    }
}

impl AuditPort for Ports {
    fn read_tail(
        &self,
        _limit: usize,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        unreachable!("read_tail: not used by this unit")
    }
    fn read_since(
        &self,
        _after_seq: u64,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        unreachable!("read_since: not used by this unit")
    }
    fn append(
        &self,
        event: &SanitizedAuditEvent,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditRecord, WeftonError> {
        let raw = wefton_state_ports::audit::sanitized_audit_event_value(event).clone();
        self.world.events.lock().unwrap().push(raw.clone());
        Ok(AuditRecord {
            seq: 1,
            ts: SystemTime::UNIX_EPOCH,
            actor: String::new(),
            action: String::new(),
            scope: JsonValue::Null,
            correlation_id: JsonValue::Null,
            data: JsonValue::Null,
            prev_hash: String::new(),
            hash: String::new(),
            raw,
        })
    }
    fn verify(
        &self,
        _options: &AuditVerifyOptions,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditVerification, WeftonError> {
        Err(unused("audit verify"))
    }
    fn archive(
        &self,
        _request: &AuditArchiveRequest,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditArchiveResult, WeftonError> {
        Err(unused("audit archive"))
    }
}

impl CredentialPort for Ports {
    fn save(
        &self,
        _context: &UsageLaunchContext,
        _value: &[u8],
    ) -> Result<DurableCommit<CredentialReference>, WeftonError> {
        Err(unused("credential save"))
    }
    fn acquire(
        &self,
        _reference: &CredentialReference,
        _context: &UsageLaunchContext,
    ) -> Result<Box<dyn CredentialLease>, WeftonError> {
        Err(unused("credential acquire"))
    }
}

impl FilesystemPort for Ports {
    fn allocate_disposable_copy(
        &self,
        _source: &wefton_state_ports::filesystem::AcquisitionRequest,
        _cwd: &std::path::Path,
        _parent: &std::path::Path,
    ) -> Result<
        wefton_state_ports::filesystem::DisposableCopy,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "allocate_disposable_copy is unsupported here".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }
    fn entry_stat(&self, _path: &Path) -> Result<EntryStat, WeftonError> {
        unreachable!("entry_stat: not used by this unit")
    }
    fn real_path(&self, _path: &Path) -> Result<PathBuf, WeftonError> {
        unreachable!("real_path: not used by this unit")
    }
    fn readable_dir(&self, _path: &Path) -> Result<bool, WeftonError> {
        unreachable!("readable_dir: not used by this unit")
    }
    fn checked_path(
        &self,
        _path: &Path,
        _allow_missing: bool,
    ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        Ok(Box::new(Root))
    }
    fn acquire(
        &self,
        _request: &AcquisitionRequest,
    ) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
        Ok(Box::new(Boundary {
            world: Arc::clone(&self.world),
        }))
    }
}

struct Root;

impl PinnedEntry for Root {
    fn identity(&self) -> Option<EntryIdentity> {
        Some(identity(EntryKind::Directory))
    }
    fn check(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn check_parents(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

fn identity(kind: EntryKind) -> EntryIdentity {
    EntryIdentity {
        device: 1,
        inode: 1,
        birth_time: UNIX_EPOCH,
        kind,
    }
}

fn name_of(relative: &Path) -> String {
    relative.to_string_lossy().into_owned()
}

struct Boundary {
    world: Arc<World>,
}

impl FilesystemBoundary for Boundary {
    fn new_child_destination(
        &self,
        _relative: &std::path::Path,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::RenameDestination>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "new_child_destination is unsupported here".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }
    fn identity(&self) -> EntryIdentity {
        identity(EntryKind::Directory)
    }
    fn validate_for_launch(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn lease(
        &self,
        _relative: &Path,
        _options: &LeaseOptions,
    ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        Err(unused("boundary lease"))
    }
    fn stat(&self, relative: &Path) -> Result<Option<EntryIdentity>, WeftonError> {
        let present = self
            .world
            .files
            .lock()
            .unwrap()
            .contains_key(&name_of(relative));
        Ok(present.then(|| identity(EntryKind::File)))
    }
    fn list(&self, _relative: &Path) -> Result<Vec<PathBuf>, WeftonError> {
        Err(unused("boundary list"))
    }
    fn read(&self, relative: &Path) -> Result<Vec<u8>, WeftonError> {
        let name = name_of(relative);
        let bytes = self.world.files.lock().unwrap().get(&name).cloned();
        bytes.ok_or_else(|| not_found(&name))
    }
    fn create_file(
        &self,
        relative: &Path,
        bytes: &[u8],
        _permissions: u32,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        let name = name_of(relative);
        self.world
            .files
            .lock()
            .unwrap()
            .insert(name.clone(), bytes.to_vec());
        Ok(Box::new(Owned {
            world: Arc::clone(&self.world),
            name,
        }))
    }
    fn create_directory(&self, _relative: &Path) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        Err(unused("boundary create_directory"))
    }
    fn read_link(&self, _relative: &Path) -> Result<Option<PathBuf>, WeftonError> {
        unreachable!("read_link: not used by this unit")
    }
    fn create_symlink(
        &self,
        _relative: &Path,
        _target: &Path,
        _directory: bool,
    ) -> Result<(), WeftonError> {
        unreachable!("create_symlink: not used by this unit")
    }
    fn remove_link(&self, _relative: &Path) -> Result<(), WeftonError> {
        unreachable!("remove_link: not used by this unit")
    }
    fn remove_tree(&self, _relative: &Path) -> Result<(), WeftonError> {
        unreachable!("remove_tree: not used by this unit")
    }
    fn acquire_owned(
        &self,
        relative: &Path,
        _expected: &EntryIdentity,
        _ownership_ref: &str,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        let name = name_of(relative);
        if !self.world.files.lock().unwrap().contains_key(&name) {
            return Err(not_found(&name));
        }
        Ok(Box::new(Owned {
            world: Arc::clone(&self.world),
            name,
        }))
    }
    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

struct Owned {
    world: Arc<World>,
    name: String,
}

impl wefton_state_ports::filesystem::RenameDestination for Owned {}

impl OwnedEntry for Owned {
    fn identity(&self) -> EntryIdentity {
        identity(EntryKind::File)
    }
    fn write(&mut self, bytes: &[u8], _permissions: u32) -> Result<(), WeftonError> {
        self.world
            .files
            .lock()
            .unwrap()
            .insert(self.name.clone(), bytes.to_vec());
        Ok(())
    }
    fn rename(
        &mut self,
        _destination: &mut dyn wefton_state_ports::filesystem::RenameDestination,
    ) -> Result<(), WeftonError> {
        Err(unused("owned rename"))
    }
    fn remove(self: Box<Self>) -> Result<(), WeftonError> {
        Err(unused("owned remove"))
    }
}

fn manifest_entry() -> ManifestEntry {
    ManifestEntry {
        id: "fixture-plugin".to_string(),
        state: wefton_contracts::proto_vocab::PluginState::Ready,
        path: None,
        plugin_version: String::new(),
        digest: String::new(),
        command: None,
        serve: false,
        report_tested_at: None,
        report_status: None,
        fixture: true,
        manifest: JsonValue::Object(BTreeMap::new()),
    }
}

struct Plugins {
    entries: usize,
}

impl PluginService for Plugins {
    fn manifest_inventory(&self) -> Result<Vec<ManifestEntry>, WeftonError> {
        Ok((0..self.entries).map(|_| manifest_entry()).collect())
    }
    fn approve(&self, _plugin_id: &str) -> Result<ManifestEntry, WeftonError> {
        Err(unused("approve"))
    }
    fn probe(&self, _plugin_id: &str) -> Result<ProbeReport, WeftonError> {
        Err(unused("probe"))
    }
}

struct Isolation {
    sandbox: bool,
}

impl IsolationService for Isolation {
    fn authorize_launch(
        &self,
        _request: &BackendSpawnRequest,
    ) -> Result<AuthorizedLaunch, WeftonError> {
        Err(unused("authorize_launch"))
    }
    fn prepare_mount(&self, _plan: &MountPlan) -> Result<MountPlan, WeftonError> {
        Err(unused("prepare_mount"))
    }
    fn credential_context(&self, _project_id: &str) -> Result<UsageLaunchContext, WeftonError> {
        Err(unused("credential_context"))
    }
    fn egress_plan(&self, _project_id: &str) -> Result<EgressPlan, WeftonError> {
        Err(unused("egress_plan"))
    }
    fn launch_context(&self, _project_id: &str) -> Result<UsageLaunchContext, WeftonError> {
        if !self.sandbox {
            let details = BTreeMap::from([("reason".to_string(), text("sandbox_policy_required"))]);
            let message =
                "the project has no sandbox (reason: sandbox_policy_required)".to_string();
            return Err(WeftonError {
                code: ErrorCode::Forbidden,
                message,
                details,
            });
        }
        Ok(UsageLaunchContext {
            effective_os_identity: "os-user".to_string(),
            launch_context_ref: "ctx-1".to_string(),
            credential_reference: None,
            access_requirements: Vec::new(),
        })
    }
}

struct Backend {
    world: Arc<World>,
}

impl IsolationBackend for Backend {
    fn engine_command(
        &self,
        _argv: &[String],
        _timeout: Duration,
    ) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> {
        unreachable!("engine_command: not used by this unit")
    }
    fn probe(
        &self,
        _request: &wefton_contracts::platform_records::BackendProbeRequest,
    ) -> Result<wefton_contracts::platform_records::BackendProbeResult, WeftonError> {
        Err(unused("probe"))
    }
    fn spawn(
        &self,
        _request: &BackendSpawnRequest,
    ) -> wefton_contracts::platform_records::BackendLaunchResult {
        panic!("spawn is not reached by these tests")
    }
    fn network_apply(
        &self,
        _request: &wefton_contracts::platform_records::NetworkApplyRequest,
    ) -> Result<NetworkApplyResult, WeftonError> {
        Err(unused("network_apply"))
    }
    fn exec_bounded(
        &self,
        _request: &BoundedExecRequest,
    ) -> Result<BoundedExecResult, WeftonError> {
        *self.world.exec_calls.lock().unwrap() += 1;
        Err(unused("exec_bounded"))
    }
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn object(pairs: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(
        pairs
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect(),
    )
}

fn catalog_json(cli: &str, model: &str) -> JsonValue {
    object(vec![
        ("cli", text(cli)),
        ("model", text(model)),
        ("efforts", JsonValue::Array(Vec::new())),
    ])
}

fn seed_policy(
    world: &World,
    catalog: Vec<JsonValue>,
    assignments: JsonValue,
    leader: Option<&str>,
) {
    let mut fields = BTreeMap::new();
    fields.insert("catalog".to_string(), JsonValue::Array(catalog));
    fields.insert("assignments".to_string(), assignments);
    fields.insert(
        "agentOverrides".to_string(),
        JsonValue::Object(BTreeMap::new()),
    );
    if let Some(id) = leader {
        fields.insert("leaderAgentId".to_string(), text(id));
    }
    world.records.lock().unwrap().insert(
        ("model-policy".to_string(), "policy".to_string()),
        (1, fields),
    );
}

fn policy_catalog(rows: &[(&str, &str)]) -> Vec<JsonValue> {
    rows.iter()
        .map(|(cli, model)| catalog_json(cli, model))
        .collect()
}

fn catalog_entry(cli: &str, model: &str, efforts: &[&str], cli_id: Option<&str>) -> CatalogEntry {
    CatalogEntry {
        cli: cli.to_string(),
        model: model.to_string(),
        efforts: efforts.iter().map(|level| level.to_string()).collect(),
        cli_id: cli_id.map(str::to_string),
        price: None,
        effort_multipliers: None,
        tier_evidence: None,
        tier_override: None,
        available: None,
        discovery_source: None,
        raw_ids: Vec::new(),
        tier_provenance: None,
        price_provenance: None,
        usage_provenance: None,
        research_state: None,
        alias_for: None,
        probed_at: None,
        probed_binary_hash: None,
        probed_sign_in: None,
    }
}

fn at(millis: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_millis(millis)
}

fn refusal<T>(result: Result<T, WeftonError>) -> WeftonError {
    match result {
        Ok(_) => panic!("expected a refusal, got Ok"),
        Err(error) => error,
    }
}

fn reason(error: &WeftonError) -> String {
    match error.details.get("reason") {
        Some(JsonValue::String(value)) => value.clone(),
        _ => String::from("<none>"),
    }
}

fn sync_request(actor: &str, apply: bool) -> SyncRequest {
    SyncRequest {
        project_id: "project-p".to_string(),
        actor: actor.to_string(),
        apply,
        dry_run: false,
        now: at(0),
        mark_reminded: false,
        verbose: false,
        automatic_trigger: None,
        per_runtime_discovery: false,
    }
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| value.to_string()).collect()
}

#[test]
fn g8_discovery_timeout_60s() {
    assert_eq!(discovery_timeout(), Duration::from_secs(60));
}

#[test]
fn g8_discover_timeout_zero_refused() {
    let world = ports();
    let backend = Backend {
        world: Arc::clone(&world.world),
    };
    let error = refusal(discover_models(
        &manifest_entry(),
        "project-p",
        &world,
        &Isolation { sandbox: true },
        &backend,
        Duration::ZERO,
        None,
    ));
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(reason(&error), "argument_invalid");
    assert_eq!(*world.world.exec_calls.lock().unwrap(), 0);
}

#[test]
fn g8_discover_no_list_command() {
    let world = ports();
    let backend = Backend {
        world: Arc::clone(&world.world),
    };
    let error = refusal(discover_models(
        &manifest_entry(),
        "project-p",
        &world,
        &Isolation { sandbox: true },
        &backend,
        Duration::from_secs(60),
        None,
    ));
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(reason(&error), "no_model_list");
    assert_eq!(*world.world.exec_calls.lock().unwrap(), 0);
}

#[test]
fn g2_sync_no_sandbox_refused() {
    let world = ports();
    let backend = Backend {
        world: Arc::clone(&world.world),
    };
    let mut said = Vec::new();
    let mut warned = Vec::new();
    let error = refusal(sync_models(
        &sync_request("human:tester", true),
        &world,
        &Plugins { entries: 1 },
        &Isolation { sandbox: false },
        &backend,
        None,
        &mut |line: &str| said.push(line.to_string()),
        &mut |line: &str| warned.push(line.to_string()),
    ));
    assert_eq!(reason(&error), "sandbox_policy_required");
    assert_eq!(*world.world.exec_calls.lock().unwrap(), 0);
    assert!(said.is_empty() && warned.is_empty());
}

#[test]
fn g2_sync_agent_actor_refused() {
    let world = ports();
    let backend = Backend {
        world: Arc::clone(&world.world),
    };
    let actor = "agent:agent_0123456789abcdef0123456789abcdef";
    let error = refusal(sync_models(
        &sync_request(actor, true),
        &world,
        &Plugins { entries: 1 },
        &Isolation { sandbox: true },
        &backend,
        None,
        &mut |_| {},
        &mut |_| {},
    ));
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(
        error
            .message
            .contains("models sync needs --actor human:<name>")
    );
    assert_eq!(*world.world.exec_calls.lock().unwrap(), 0);
}

#[test]
fn g2_sync_nothing_ran() {
    let world = ports();
    let backend = Backend {
        world: Arc::clone(&world.world),
    };
    let result = sync_models(
        &sync_request("human:tester", true),
        &world,
        &Plugins { entries: 1 },
        &Isolation { sandbox: true },
        &backend,
        None,
        &mut |_| {},
        &mut |_| {},
    );
    let result = result.unwrap_or_else(|_| panic!("nothing ran is an Ok result"));
    assert!(!result.ran_any);
    assert!(!result.applied);
    assert!(result.outcomes.is_empty());
}

#[test]
fn g2_missing_state_file_name() {
    assert_eq!(missing_state_file(), "models-missing.json");
}

#[test]
fn g2_reminder_days_seven() {
    assert_eq!(reminder_days(), 7);
}

#[test]
fn g2_missing_state_file_bytes() {
    let world = ports();
    let missing = [catalog_entry("alpha", "alpha/one", &[], None)];
    let catalog = [catalog_entry("alpha", "alpha/one", &[], None)];
    let assignments = ModelAssignments {
        leader: None,
        runtimes: BTreeMap::new(),
    };
    let rows = record_missing(
        &world,
        &missing,
        &[],
        &catalog,
        &assignments,
        at(1_000),
        false,
    );
    assert_eq!(rows.map(|rows| rows.len()).unwrap_or(0), 1);
    let bytes = world
        .world
        .files
        .lock()
        .unwrap()
        .get("models-missing.json")
        .cloned()
        .unwrap_or_else(|| panic!("state file was written"));
    let expected = r#"{
  "version": 1,
  "entries": [
    {
      "cli": "alpha",
      "model": "alpha/one",
      "firstMissingAt": "1970-01-01T00:00:01.000Z",
      "lastSeenMissingAt": "1970-01-01T00:00:01.000Z",
      "lastRemindedAt": "1970-01-01T00:00:01.000Z",
      "confirmed": true
    }
  ]
}
"#;
    assert_eq!(std::str::from_utf8(&bytes).unwrap_or(""), expected);
}
#[test]
fn g2_missing_state_damaged_reads_empty() {
    let world = ports();
    let state = read_missing_state(&world);
    assert!(
        state
            .unwrap_or_else(|_| panic!("absent is empty"))
            .entries
            .is_empty()
    );
    world
        .world
        .files
        .lock()
        .unwrap()
        .insert("models-missing.json".to_string(), b"not json".to_vec());
    let state = read_missing_state(&world);
    let state = state.unwrap_or_else(|_| panic!("damaged is empty"));
    assert!(state.entries.is_empty());
    assert_eq!(state.version, 1);
}

#[test]
fn g2_missing_state_cjk_space_roundtrip() {
    let world = ports();
    let missing = [catalog_entry("cli 路徑", "模型 one", &[], None)];
    let catalog = [catalog_entry("cli 路徑", "模型 one", &[], None)];
    let assignments = ModelAssignments {
        leader: None,
        runtimes: BTreeMap::new(),
    };
    let rows = record_missing(
        &world,
        &missing,
        &[],
        &catalog,
        &assignments,
        at(1_000),
        false,
    );
    assert_eq!(rows.map(|rows| rows.len()).unwrap_or(0), 1);
    let state = read_missing_state(&world).unwrap_or_else(|_| panic!("state reads back"));
    assert_eq!(state.entries.len(), 1);
    assert_eq!(state.entries[0].cli, "cli 路徑");
    assert_eq!(state.entries[0].model, "模型 one");
}

#[test]
fn g2_missing_reminders_seven_days() {
    let world = ports();
    let start = 1_793_491_200_000_u64;
    let missing = [catalog_entry("alpha", "alpha/two", &[], None)];
    let catalog = [catalog_entry("alpha", "alpha/two", &[], None)];
    let assignments = ModelAssignments {
        leader: None,
        runtimes: BTreeMap::new(),
    };
    let checked = ["alpha".to_string()];
    let days_ms: [u64; 6] = [
        0,
        3 * 86_400_000,
        596_160_000,
        7 * 86_400_000,
        10 * 86_400_000,
        14 * 86_400_000,
    ];
    let mut due_flags = Vec::new();
    for offset in days_ms {
        let rows = record_missing(
            &world,
            &missing,
            &checked,
            &catalog,
            &assignments,
            at(start + offset),
            true,
        );
        let rows = rows.unwrap_or_else(|_| panic!("record_missing succeeds"));
        assert_eq!(rows.len(), 1);
        due_flags.push(rows[0].due);
    }
    assert_eq!(due_flags, [true, false, false, true, false, true]);
}

#[test]
fn g2_assignment_uses_lists_role() {
    let assignments = ModelAssignments {
        leader: None,
        runtimes: BTreeMap::from([(
            "alpha".to_string(),
            RoleAssignments {
                leader: None,
                worker: Some(ModelAssignment {
                    model: "alpha/three".to_string(),
                    effort: None,
                }),
                reviewer: None,
            },
        )]),
    };
    assert_eq!(
        assignment_uses(&assignments, "alpha", "alpha/three"),
        strings(&["alpha.worker"])
    );
}

#[test]
fn g2_assignment_uses_empty_when_unused() {
    let assignments = ModelAssignments {
        leader: None,
        runtimes: BTreeMap::from([(
            "alpha".to_string(),
            RoleAssignments {
                leader: None,
                worker: Some(ModelAssignment {
                    model: "alpha/one".to_string(),
                    effort: None,
                }),
                reviewer: None,
            },
        )]),
    };
    assert!(assignment_uses(&assignments, "alpha", "alpha/three").is_empty());
}

fn prune_fixture(world: &Ports, assignments: JsonValue) {
    let rows = [
        ("alpha", "alpha/one"),
        ("alpha", "alpha/two"),
        ("alpha", "alpha/three"),
    ];
    seed_policy(
        &world.world,
        policy_catalog(&rows),
        assignments,
        Some("agent_leader"),
    );
    let catalog = [
        catalog_entry("alpha", "alpha/one", &[], None),
        catalog_entry("alpha", "alpha/two", &[], None),
        catalog_entry("alpha", "alpha/three", &[], None),
    ];
    let missing = [
        catalog_entry("alpha", "alpha/two", &[], None),
        catalog_entry("alpha", "alpha/three", &[], None),
    ];
    let no_assignments = ModelAssignments {
        leader: None,
        runtimes: BTreeMap::new(),
    };
    let checked = ["alpha".to_string()];
    let rows = record_missing(
        world,
        &missing,
        &checked,
        &catalog,
        &no_assignments,
        at(1_000),
        false,
    );
    assert!(rows.is_ok(), "the fixture state records");
}

fn stored_catalog_len(world: &World) -> usize {
    let records = world.records.lock().unwrap();
    let key = ("model-policy".to_string(), "policy".to_string());
    match records
        .get(&key)
        .and_then(|(_, fields)| fields.get("catalog"))
    {
        Some(JsonValue::Array(items)) => items.len(),
        _ => 0,
    }
}

fn alpha_assigned_to_two() -> JsonValue {
    object(vec![(
        "alpha",
        object(vec![("worker", object(vec![("model", text("alpha/two"))]))]),
    )])
}

#[test]
fn g3_prune_dry_run_removes_nothing() {
    let world = ports();
    prune_fixture(&world, JsonValue::Object(BTreeMap::new()));
    let result = prune_missing(&world, "human:tester", false);
    let result = result.unwrap_or_else(|_| panic!("the dry run is Ok"));
    assert!(!result.applied);
    assert!(result.removed.is_empty());
    let models: Vec<&str> = result.candidates.iter().map(|c| c.model.as_str()).collect();
    assert_eq!(models, ["alpha/two", "alpha/three"]);
    assert_eq!(stored_catalog_len(&world.world), 3);
}

#[test]
fn g3_prune_blocked_by_assignment() {
    let world = ports();
    prune_fixture(&world, alpha_assigned_to_two());
    let result = prune_missing(&world, "human:tester", true);
    let result = result.unwrap_or_else(|_| panic!("a blocked prune is Ok"));
    assert_eq!(result.blocked.len(), 1);
    let first = &result.blocked[0];
    assert_eq!(
        (first.cli.as_str(), first.model.as_str()),
        ("alpha", "alpha/two")
    );
    assert_eq!(first.assigned, strings(&["alpha.worker"]));
    assert!(result.removed.is_empty());
    assert!(!result.applied);
    assert_eq!(stored_catalog_len(&world.world), 3);
}

#[test]
fn g3_prune_worker_reviewer_refused() {
    let world = ports();
    prune_fixture(&world, JsonValue::Object(BTreeMap::new()));
    for actor in ["agent:agent_worker", "agent:agent_reviewer"] {
        let error = refusal(prune_missing(&world, actor, true));
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert_eq!(reason(&error), "catalog_human_only");
    }
    assert_eq!(stored_catalog_len(&world.world), 3);
}

fn sync_actor_refusal(actor: &str) -> WeftonError {
    let world = ports();
    let backend = Backend {
        world: Arc::clone(&world.world),
    };
    refusal(sync_models(
        &sync_request(actor, false),
        &world,
        &Plugins { entries: 0 },
        &Isolation { sandbox: true },
        &backend,
        None,
        &mut |_| {},
        &mut |_| {},
    ))
}

#[test]
fn edge_sync_actor_empty() {
    let error = sync_actor_refusal("");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(reason(&error), "actor_not_human");
}

#[test]
fn edge_sync_actor_whitespace() {
    let error = sync_actor_refusal(" \t ");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(reason(&error), "actor_not_human");
}

#[test]
fn edge_sync_actor_zero_text() {
    let error = sync_actor_refusal("0");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(reason(&error), "actor_not_human");
}

#[test]
fn edge_sync_actor_negative_text() {
    let error = sync_actor_refusal("-1");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(reason(&error), "actor_not_human");
}

#[test]
fn edge_sync_actor_non_ascii() {
    let error = sync_actor_refusal("人類:測試");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(reason(&error), "actor_not_human");
}

#[test]
fn edge_sync_actor_unknown_id() {
    let error = sync_actor_refusal("agent:unregistered");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(reason(&error), "actor_not_human");
}

#[test]
fn scheduled_actor_cannot_be_spoofed_through_public_sync() {
    let error = sync_actor_refusal("system:maintenance");
    assert_eq!(reason(&error), "actor_not_human");
}

#[test]
fn edge_sync_actor_valid() {
    let world = ports();
    let backend = Backend {
        world: Arc::clone(&world.world),
    };
    let result = sync_models(
        &sync_request("human:tester", false),
        &world,
        &Plugins { entries: 0 },
        &Isolation { sandbox: true },
        &backend,
        None,
        &mut |_| {},
        &mut |_| {},
    )
    .unwrap_or_else(|_| panic!("human actor is accepted"));
    assert!(!result.ran_any);
    assert!(!result.applied);
}

#[test]
fn edge_sync_actor_model_refused() {
    let world = ports();
    let backend = Backend {
        world: Arc::clone(&world.world),
    };
    let error = refusal(sync_models(
        &sync_request("model:atlas", false),
        &world,
        &Plugins { entries: 0 },
        &Isolation { sandbox: true },
        &backend,
        None,
        &mut |_| {},
        &mut |_| {},
    ));
    assert_eq!(reason(&error), "actor_not_human");
}

#[test]
fn edge_sync_state_valid() {
    let world = ports();
    let backend = Backend {
        world: Arc::clone(&world.world),
    };
    let result = sync_models(
        &sync_request("human:tester", false),
        &world,
        &Plugins { entries: 0 },
        &Isolation { sandbox: true },
        &backend,
        None,
        &mut |_| {},
        &mut |_| {},
    )
    .unwrap_or_else(|_| panic!("the state ports support an idle sync"));
    assert!(!result.ran_any);
    assert!(result.outcomes.is_empty());
}

#[test]
fn edge_prune_state_valid() {
    let world = ports();
    prune_fixture(&world, JsonValue::Object(BTreeMap::new()));
    let result = prune_missing(&world, "human:tester", false)
        .unwrap_or_else(|_| panic!("the state ports support a dry run"));
    assert!(!result.applied);
    assert_eq!(result.candidates.len(), 2);
    assert_eq!(stored_catalog_len(&world.world), 3);
}

#[test]
fn edge_prune_actor_valid() {
    let world = ports();
    prune_fixture(&world, JsonValue::Object(BTreeMap::new()));
    let result = prune_missing(&world, "human:tester", false)
        .unwrap_or_else(|_| panic!("human actors are accepted for a dry run"));
    assert!(!result.applied);
    assert_eq!(result.candidates.len(), 2);
}

#[test]
fn edge_prune_actor_model_refused() {
    let world = ports();
    prune_fixture(&world, JsonValue::Object(BTreeMap::new()));
    let error = refusal(prune_missing(&world, "model:atlas", true));
    assert_eq!(reason(&error), "catalog_human_only");
}

fn prune_actor_refusal(actor: &str) -> WeftonError {
    let world = ports();
    prune_fixture(&world, JsonValue::Object(BTreeMap::new()));
    refusal(prune_missing(&world, actor, true))
}

#[test]
fn edge_prune_actor_empty() {
    let error = prune_actor_refusal("");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(reason(&error), "catalog_human_only");
}

#[test]
fn edge_prune_actor_whitespace() {
    let error = prune_actor_refusal(" \t ");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(reason(&error), "catalog_human_only");
}

#[test]
fn edge_prune_actor_zero_text() {
    let error = prune_actor_refusal("0");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(reason(&error), "catalog_human_only");
}

#[test]
fn edge_prune_actor_negative_text() {
    let error = prune_actor_refusal("-1");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(reason(&error), "catalog_human_only");
}

#[test]
fn edge_prune_actor_non_ascii() {
    let error = prune_actor_refusal("人類:測試");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(reason(&error), "catalog_human_only");
}

#[test]
fn edge_prune_actor_extra_field() {
    let error = prune_actor_refusal("agent:unknown extra");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(reason(&error), "catalog_human_only");
}

#[test]
fn edge_prune_actor_unknown_id() {
    let error = prune_actor_refusal("agent:unknown");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(reason(&error), "catalog_human_only");
}

#[test]
fn edge_model_catalog_service_state_valid() {
    let state = Arc::new(ports());
    let backend_world = Arc::new(World::default());
    let service = model_catalog_service(
        state,
        Arc::new(Plugins { entries: 0 }),
        Arc::new(Isolation { sandbox: true }),
        Arc::new(Backend {
            world: backend_world,
        }),
    );
    assert_eq!(
        service.cost_policy().ok(),
        Some(wefton_feature_ports::models::CostPolicy)
    );
}

#[test]
fn choice_service_binds_state_without_access() {
    let state = Arc::new(ports());
    let service = wefton_models::explain::model_choice_service(state.clone());
    assert_eq!(Arc::strong_count(&state), 2);
    let cloned = service.clone();
    assert_eq!(Arc::strong_count(&state), 3);
    drop((service, cloned));
    assert_eq!(Arc::strong_count(&state), 1);
}

#[path = "u_c5_models2_models_catalog_b/l31_choice.rs"]
mod l31_choice;

#[test]
fn gops_models_leader_agent_passes_without_project() {
    let world = ports();
    world
        .world
        .records
        .lock()
        .unwrap()
        .insert(("projects".into(), "p".into()), (1, BTreeMap::new()));
    world.world.records.lock().unwrap().insert(
        ("agents".into(), "lead".into()),
        (
            1,
            BTreeMap::from([
                ("role".into(), text("leader")),
                ("status".into(), text("ACTIVE")),
            ]),
        ),
    );
    let backend = Backend {
        world: Arc::clone(&world.world),
    };
    for project in ["", "  "] {
        let mut request = sync_request("agent:lead", false);
        request.project_id = project.into();
        assert!(
            sync_models(
                &request,
                &world,
                &Plugins { entries: 0 },
                &Isolation { sandbox: true },
                &backend,
                None,
                &mut |_| {},
                &mut |_| {}
            )
            .is_ok()
        );
    }
}

#[test]
fn gops_models_no_executor_audited() {
    let world = ports();
    let backend = Backend {
        world: Arc::clone(&world.world),
    };
    for actor in ["human:tester", "agent:lead"] {
        if actor.starts_with("agent:") {
            world.world.records.lock().unwrap().insert(
                ("model-policy".into(), "policy".into()),
                (1, BTreeMap::from([("leaderAgentId".into(), text("lead"))])),
            );
        }
        assert!(
            sync_models(
                &sync_request(actor, false),
                &world,
                &Plugins { entries: 0 },
                &Isolation { sandbox: true },
                &backend,
                None,
                &mut |_| {},
                &mut |_| {}
            )
            .is_ok()
        );
        let events = world.world.events.lock().unwrap();
        let JsonValue::Object(event) = events.last().unwrap() else {
            panic!("event object")
        };
        assert_eq!(event.get("actor"), Some(&text(actor)));
        assert_eq!(event.get("action"), Some(&text("models.sync")));
        let Some(JsonValue::Object(data)) = event.get("data") else {
            panic!("event data")
        };
        assert_eq!(data.get("gate"), Some(&text("B14")));
        assert_eq!(data.get("outcome"), Some(&text("nothing_ran")));
    }
}

#[test]
fn dry_run_models_no_executor_skips_audit() {
    let world = ports();
    let backend = Backend {
        world: Arc::clone(&world.world),
    };
    let mut request = sync_request("human:tester", false);
    request.dry_run = true;
    assert!(
        sync_models(
            &request,
            &world,
            &Plugins { entries: 0 },
            &Isolation { sandbox: true },
            &backend,
            None,
            &mut |_| {},
            &mut |_| {}
        )
        .is_ok()
    );
    assert!(world.world.events.lock().unwrap().is_empty());
}

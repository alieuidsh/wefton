use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline, PlatformScope};
use wefton_contracts::platform_recovery_records::{
    RegistrationKind, RegistrationResult, RegistrationStatus, RelaunchAccounting,
};
use wefton_contracts::platform_tree_records::LifecycleClaim;
use wefton_contracts::usage_records::UsageLaunchContext;
use wefton_execution_ports::platform::{
    RegistrationApplyRequest, RegistrationDisableRequest, RegistrationPlanRequest,
    RegistrationPort, RegistrationRemoveRequest,
};
use wefton_feature_ports::setup::RegistrationApplyRequest as FeatureApply;
use wefton_feature_ports::setup::RegistrationDisableRequest as FeatureDisable;
use wefton_feature_ports::setup::RegistrationPlanRequest as FeaturePlan;
use wefton_feature_ports::setup::RegistrationRemoveRequest as FeatureRemove;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_setup::startup_choice::{
    StartupApplyResult, StartupChoice, apply_confirmed_startup_choice, disable_startup_registration,
};
use wefton_state_ports::audit::{
    AuditArchiveRequest, AuditArchiveResult, AuditPort, AuditRecord, AuditVerification,
    AuditVerifyOptions, SanitizedAuditEvent,
};
use wefton_state_ports::credentials::{CredentialLease, CredentialPort, CredentialReference};
use wefton_state_ports::filesystem::{
    AcquisitionRequest, FilesystemBoundary, FilesystemPort, PinnedEntry,
};
use wefton_state_ports::store::{
    AdvisoryLock, DurableCommit, InsertRecord, LockOptions, StatePorts, StorePort, StoredRecord,
    VersionedPatch,
};

pub const REG_ID: &str = "wefton-startup-ae339e9794479d33a7ff607b8eae2137";

pub type Log = Arc<Mutex<Vec<String>>>;

macro_rules! plan_fields {
    ($t:ident, $req:expr) => {
        $t {
            interface_revision: "S15-IF-2".to_string(),
            schema_version: 1,
            request_id: $req.to_string(),
            scope: scope(),
            reason_code: "setup.startup".to_string(),
            operation_id: "op-1".to_string(),
            requester_identity: "setup-actor".to_string(),
            deadline: deadline(),
            registration_id: REG_ID.to_string(),
            install_record_id: "install-1".to_string(),
            kind: RegistrationKind::StartupEntry,
            os_object_identity: "obj-1".to_string(),
            owner_user_or_service_account: "owner-1".to_string(),
            executable_identity: "exe-1".to_string(),
            argv_template_ref: "argv-1".to_string(),
            working_directory_identity: "wd-1".to_string(),
            active_install_pointer_ref: "ptr-1".to_string(),
            restart_policy_ref: "restart-1".to_string(),
            relaunch_attempt_ledger_ref: "ledger-1".to_string(),
            relaunch_accounting: RelaunchAccounting::Native,
            desired_enabled: true,
            confirmed_choice_revision: 1,
            setup_resume: false,
            privilege_requirement: "none".to_string(),
        }
    };
}

macro_rules! apply_fields {
    ($t:ident, $req:expr, $revision:expr, $desired:expr) => {
        $t {
            interface_revision: "S15-IF-2".to_string(),
            schema_version: 1,
            request_id: $req.to_string(),
            scope: scope(),
            reason_code: "setup.startup".to_string(),
            operation_id: "op-1".to_string(),
            requester_identity: "setup-actor".to_string(),
            deadline: deadline(),
            registration_id: REG_ID.to_string(),
            install_record_id: "install-1".to_string(),
            expected_record_revision: 0,
            kind: RegistrationKind::StartupEntry,
            os_object_identity: "obj-1".to_string(),
            owner_user_or_service_account: "owner-1".to_string(),
            created_by_wefton: true,
            executable_identity: "exe-1".to_string(),
            argv_template_ref: "argv-1".to_string(),
            working_directory_identity: "wd-1".to_string(),
            active_install_pointer_ref: "ptr-1".to_string(),
            restart_policy_ref: "restart-1".to_string(),
            relaunch_attempt_ledger_ref: "ledger-1".to_string(),
            relaunch_accounting: RelaunchAccounting::Native,
            desired_enabled: $desired,
            confirmed_choice_revision: $revision,
            content_identity: "content-1".to_string(),
            setup_resume: false,
            privilege_requirement: "none".to_string(),
        }
    };
}

macro_rules! disable_fields {
    ($t:ident, $req:expr, $revision:expr) => {
        $t {
            interface_revision: "S15-IF-2".to_string(),
            schema_version: 1,
            request_id: $req.to_string(),
            scope: scope(),
            reason_code: "setup.startup".to_string(),
            operation_id: "op-1".to_string(),
            requester_identity: "setup-actor".to_string(),
            deadline: deadline(),
            registration_id: REG_ID.to_string(),
            install_record_id: "install-1".to_string(),
            expected_record_revision: 1,
            kind: RegistrationKind::StartupEntry,
            os_object_identity: "obj-1".to_string(),
            owner_user_or_service_account: "owner-1".to_string(),
            executable_identity: "exe-1".to_string(),
            active_install_pointer_ref: "ptr-1".to_string(),
            desired_enabled: false,
            confirmed_choice_revision: $revision,
            content_identity: "content-1".to_string(),
            setup_resume: false,
            privilege_requirement: "none".to_string(),
        }
    };
}

macro_rules! remove_fields {
    ($t:ident, $req:expr) => {
        $t {
            interface_revision: "S15-IF-2".to_string(),
            schema_version: 1,
            request_id: $req.to_string(),
            scope: scope(),
            reason_code: "setup.startup".to_string(),
            operation_id: "op-1".to_string(),
            requester_identity: "setup-actor".to_string(),
            deadline: deadline(),
            registration_id: REG_ID.to_string(),
            install_record_id: "install-1".to_string(),
            expected_record_revision: 1,
            kind: RegistrationKind::StartupEntry,
            os_object_identity: "obj-1".to_string(),
            owner_user_or_service_account: "owner-1".to_string(),
            executable_identity: "exe-1".to_string(),
            active_install_pointer_ref: "ptr-1".to_string(),
            desired_enabled: false,
            confirmed_choice_revision: 2,
            content_identity: "content-1".to_string(),
            setup_resume: false,
            privilege_requirement: "none".to_string(),
            relaunch_attempt_ledger_ref: "ledger-1".to_string(),
        }
    };
}

pub fn scope() -> PlatformScope {
    PlatformScope {
        os: "win32".to_string(),
        user_identity: "user-identity".to_string(),
        data_dir_identity: "data-dir-identity".to_string(),
        project_id: None,
    }
}

pub fn deadline() -> PlatformDeadline {
    PlatformDeadline {
        operation_id: "op-1".to_string(),
        phase: "apply".to_string(),
        remaining_ms: 10_000,
        absolute_not_after_utc: None,
        clock_evidence: ClockEvidence::Verified,
    }
}

pub fn claim(claim_ref: &str) -> LifecycleClaim {
    LifecycleClaim {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-1".to_string(),
        scope: scope(),
        reason_code: "setup.startup".to_string(),
        data_dir_identity: "data-dir-identity".to_string(),
        owner_identity: "owner-1".to_string(),
        owner_epoch: 1,
        fencing_revision: 1,
        resource_identity: "resource-1".to_string(),
        claim_ref: claim_ref.to_string(),
    }
}

pub fn choice(on: bool, revision: u64) -> StartupChoice {
    StartupChoice {
        start_at_sign_in: on,
        confirmed_choice_revision: revision,
    }
}

pub fn exec_plan(request_id: &str) -> RegistrationPlanRequest {
    plan_fields!(RegistrationPlanRequest, request_id)
}

pub fn exec_apply(request_id: &str) -> RegistrationApplyRequest {
    apply_fields!(RegistrationApplyRequest, request_id, 1, true)
}

pub fn exec_disable() -> RegistrationDisableRequest {
    disable_fields!(RegistrationDisableRequest, "req-1", 2)
}

pub fn exec_remove(request_id: &str) -> RegistrationRemoveRequest {
    remove_fields!(RegistrationRemoveRequest, request_id)
}

pub fn feature_plan(request_id: &str) -> FeaturePlan {
    plan_fields!(FeaturePlan, request_id)
}

pub fn feature_apply(request_id: &str, revision: u64, desired: bool) -> FeatureApply {
    apply_fields!(FeatureApply, request_id, revision, desired)
}

pub fn feature_disable(request_id: &str, revision: u64) -> FeatureDisable {
    disable_fields!(FeatureDisable, request_id, revision)
}

pub fn feature_remove(request_id: &str) -> FeatureRemove {
    remove_fields!(FeatureRemove, request_id)
}

pub fn apply_on(
    state: &FakeState,
    port: &FakeRegistration,
    on: bool,
    revision: u64,
) -> Result<StartupApplyResult, WeftonError> {
    apply_confirmed_startup_choice(
        state,
        port,
        &choice(on, revision),
        &exec_apply("req-1"),
        &claim("claim-1"),
    )
}

pub fn disable_with(
    state: &FakeState,
    port: &FakeRegistration,
    on: bool,
    revision: u64,
) -> Result<StartupApplyResult, WeftonError> {
    disable_startup_registration(
        state,
        port,
        &choice(on, revision),
        &exec_disable(),
        &claim("claim-1"),
    )
}

pub fn fail(code: ErrorCode, message: &str) -> WeftonError {
    wefton_foundation::core_error::wefton_error(
        code,
        message,
        &BTreeMap::new(),
        &wefton_foundation::redact::held_value_registry(),
    )
}

pub fn unused() -> WeftonError {
    fail(
        ErrorCode::Unsupported,
        "not used by the startup choice tests",
    )
}

pub fn clone_record(record: &StoredRecord) -> StoredRecord {
    StoredRecord {
        id: record.id.clone(),
        version: record.version,
        fields: record.fields.clone(),
    }
}

pub fn key(collection: &str, id: &str) -> String {
    format!("{collection}/{id}")
}

pub struct FakeStore {
    log: Log,
    records: Mutex<BTreeMap<String, StoredRecord>>,
    pub fail_writes: Mutex<bool>,
}

impl FakeStore {
    pub fn edit_sole(&self, edit: impl FnOnce(&mut BTreeMap<String, JsonValue>)) {
        let mut records = self.records.lock().unwrap();
        let record = records.values_mut().next().expect("one stored record");
        edit(&mut record.fields);
    }

    fn write_allowed(&self) -> Result<(), WeftonError> {
        if *self.fail_writes.lock().unwrap() {
            return Err(fail(ErrorCode::IoError, "fake store write failed"));
        }
        self.log.lock().unwrap().push("store.write".to_string());
        Ok(())
    }
}

impl StorePort for FakeStore {
    #[rustfmt::skip]
    fn commit_audited(&self, _changes: &[wefton_state_ports::store::AuditedChange], _obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<wefton_state_ports::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "audited commit not implemented".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audited_commit_not_implemented".to_string()))]) }) }
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        Ok(self
            .records
            .lock()
            .unwrap()
            .get(&key(collection, id))
            .map(clone_record))
    }

    fn list(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        Err(unused())
    }

    fn insert(
        &self,
        collection: &str,
        record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.write_allowed()?;
        let stored = StoredRecord {
            id: record.id.clone(),
            version: 1,
            fields: record.fields.clone(),
        };
        self.records
            .lock()
            .unwrap()
            .insert(key(collection, &record.id), clone_record(&stored));
        Ok(DurableCommit { value: stored })
    }

    fn update(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
        mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.write_allowed()?;
        let slot = key(collection, id);
        let current = self
            .records
            .lock()
            .unwrap()
            .get(&slot)
            .map(clone_record)
            .ok_or_else(|| fail(ErrorCode::NotFound, "fake record missing"))?;
        if expected_version.is_some_and(|version| version != current.version) {
            return Err(fail(ErrorCode::Conflict, "fake version mismatch"));
        }
        let mut draft = clone_record(&current);
        let next = match mutator(&mut draft)? {
            Some(replacement) => replacement,
            None => draft,
        };
        let stored = StoredRecord {
            id: next.id,
            version: current.version + 1,
            fields: next.fields,
        };
        self.records
            .lock()
            .unwrap()
            .insert(slot, clone_record(&stored));
        Ok(DurableCommit { value: stored })
    }

    fn update_many(
        &self,
        _collection: &str,
        _patches: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        Err(unused())
    }

    fn delete(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        Err(unused())
    }

    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        Err(unused())
    }

    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        Err(unused())
    }

    fn acquire_file_lock(
        &self,
        _lock_file: &Path,
        _options: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        Err(unused())
    }
}

pub struct FakeAudit;

impl AuditPort for FakeAudit {
    fn read_tail(
        &self,
        _limit: usize,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        Err(unused())
    }
    fn read_since(
        &self,
        _after_seq: u64,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        Err(unused())
    }
    fn append(
        &self,
        _event: &SanitizedAuditEvent,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditRecord, WeftonError> {
        Err(unused())
    }

    fn verify(
        &self,
        _options: &AuditVerifyOptions,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditVerification, WeftonError> {
        Err(unused())
    }

    fn archive(
        &self,
        _request: &AuditArchiveRequest,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditArchiveResult, WeftonError> {
        Err(unused())
    }
}

pub struct FakeFilesystem;

impl FilesystemPort for FakeFilesystem {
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
    fn entry_stat(
        &self,
        _path: &Path,
    ) -> Result<wefton_state_ports::filesystem::EntryStat, WeftonError> {
        Err(unused())
    }
    fn real_path(&self, _path: &Path) -> Result<std::path::PathBuf, WeftonError> {
        Err(unused())
    }
    fn readable_dir(&self, _path: &Path) -> Result<bool, WeftonError> {
        Err(unused())
    }
    fn checked_path(
        &self,
        _path: &Path,
        _allow_missing: bool,
    ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        Err(unused())
    }

    fn acquire(
        &self,
        _request: &AcquisitionRequest,
    ) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
        Err(unused())
    }
}

pub struct FakeCredentials;

impl CredentialPort for FakeCredentials {
    fn save(
        &self,
        _context: &UsageLaunchContext,
        _value: &[u8],
    ) -> Result<DurableCommit<CredentialReference>, WeftonError> {
        Err(unused())
    }

    fn acquire(
        &self,
        _reference: &CredentialReference,
        _context: &UsageLaunchContext,
    ) -> Result<Box<dyn CredentialLease>, WeftonError> {
        Err(unused())
    }
}

pub struct FakeState {
    pub store: FakeStore,
    audit: FakeAudit,
    filesystem: FakeFilesystem,
    credentials: FakeCredentials,
}

impl StatePorts for FakeState {
    fn project_store(&self, _project_id: &str) -> Result<&dyn StorePort, WeftonError> {
        Err(unused())
    }
    fn store(&self) -> &dyn StorePort {
        &self.store
    }
    fn audit(&self) -> &dyn AuditPort {
        &self.audit
    }
    fn filesystem(&self) -> &dyn FilesystemPort {
        &self.filesystem
    }
    fn credentials(&self) -> &dyn CredentialPort {
        &self.credentials
    }
}

#[derive(Clone, Copy)]
pub enum Reply {
    Planned,
    Applied,
    Disabled,
    RetainedForeign,
    Unconfirmed,
    Fail,
}

pub struct FakeRegistration {
    log: Log,
    reply: Reply,
    pub seen: Mutex<Vec<String>>,
    pub full_plan: Mutex<Option<RegistrationPlanRequest>>,
    pub full_apply: Mutex<Option<(RegistrationApplyRequest, LifecycleClaim)>>,
    pub full_remove: Mutex<Option<(RegistrationRemoveRequest, LifecycleClaim)>>,
}

impl FakeRegistration {
    fn answer(
        &self,
        call: &str,
        request_id: &str,
        claim_ref: &str,
    ) -> Result<RegistrationResult, WeftonError> {
        self.log
            .lock()
            .unwrap()
            .push(format!("registration.{call}"));
        self.seen
            .lock()
            .unwrap()
            .push(format!("{call}|{request_id}|{claim_ref}"));
        let status = match self.reply {
            Reply::Planned => RegistrationStatus::Planned,
            Reply::Applied => RegistrationStatus::Applied,
            Reply::Disabled => RegistrationStatus::Disabled,
            Reply::RetainedForeign => RegistrationStatus::RetainedForeign,
            Reply::Unconfirmed => RegistrationStatus::Unconfirmed,
            Reply::Fail => return Err(fail(ErrorCode::IoError, "fake registration failed")),
        };
        Ok(RegistrationResult {
            interface_revision: "S15-IF-2".to_string(),
            schema_version: 1,
            request_id: request_id.to_string(),
            scope: scope(),
            reason_code: "setup.startup".to_string(),
            status,
            registration_id: REG_ID.to_string(),
            evidence_refs: vec!["evidence-1".to_string()],
            retained_paths: vec![std::path::PathBuf::from("retained-1")],
        })
    }
}

impl RegistrationPort for FakeRegistration {
    fn plan(&self, request: &RegistrationPlanRequest) -> Result<RegistrationResult, WeftonError> {
        *self.full_plan.lock().unwrap() = Some(request.clone());
        self.answer("plan", &request.request_id, "-")
    }

    fn apply(
        &self,
        request: &RegistrationApplyRequest,
        claim: &LifecycleClaim,
    ) -> Result<RegistrationResult, WeftonError> {
        *self.full_apply.lock().unwrap() = Some((request.clone(), claim.clone()));
        self.answer("apply", &request.request_id, &claim.claim_ref)
    }

    fn disable(
        &self,
        request: &RegistrationDisableRequest,
        claim: &LifecycleClaim,
    ) -> Result<RegistrationResult, WeftonError> {
        self.answer("disable", &request.request_id, &claim.claim_ref)
    }

    fn remove(
        &self,
        request: &RegistrationRemoveRequest,
        claim: &LifecycleClaim,
    ) -> Result<RegistrationResult, WeftonError> {
        *self.full_remove.lock().unwrap() = Some((request.clone(), claim.clone()));
        self.answer("remove", &request.request_id, &claim.claim_ref)
    }
}

pub fn new_log() -> Log {
    Arc::new(Mutex::new(Vec::new()))
}

pub fn new_state(log: &Log) -> FakeState {
    FakeState {
        store: FakeStore {
            log: Arc::clone(log),
            records: Mutex::new(BTreeMap::new()),
            fail_writes: Mutex::new(false),
        },
        audit: FakeAudit,
        filesystem: FakeFilesystem,
        credentials: FakeCredentials,
    }
}

pub fn new_port(log: &Log, reply: Reply) -> FakeRegistration {
    FakeRegistration {
        log: Arc::clone(log),
        reply,
        seen: Mutex::new(Vec::new()),
        full_plan: Mutex::new(None),
        full_apply: Mutex::new(None),
        full_remove: Mutex::new(None),
    }
}

pub fn entries(log: &Log) -> Vec<String> {
    log.lock().unwrap().clone()
}

pub fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| value.to_string()).collect()
}

pub fn expected_result(status: RegistrationStatus) -> RegistrationResult {
    RegistrationResult {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-1".to_string(),
        scope: scope(),
        reason_code: "setup.startup".to_string(),
        status,
        registration_id: REG_ID.to_string(),
        evidence_refs: vec!["evidence-1".to_string()],
        retained_paths: vec![std::path::PathBuf::from("retained-1")],
    }
}

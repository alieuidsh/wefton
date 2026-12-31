#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::SystemTime;

use wefton_contracts::activity_event::ProcessActivitySample;
use wefton_contracts::platform_tree_records::{
    ProcessTreeIdentity, TreeCloseRequest, TreeCloseResult, TreeLivenessRequest, TreeLivenessResult,
};
use wefton_contracts::usage_records::UsageLaunchContext;
use wefton_execution_ports::clock::ClockPort;
use wefton_execution_ports::process::{ChildHandle, ProcessPort, ProcessSpawnRequest};
use wefton_feature_ports::signin::SigninService;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_setup::front::{SetupFronts, setup_fronts};
use wefton_setup::n01_setup_args::parse_setup_args;
use wefton_setup::operations::setup_operations;
use wefton_state_ports::audit::{
    AuditArchiveRequest, AuditArchiveResult, AuditPort, AuditRecord, AuditVerification,
    AuditVerifyOptions, SanitizedAuditEvent,
};
use wefton_state_ports::credentials::{CredentialLease, CredentialPort, CredentialReference};
use wefton_state_ports::filesystem::{
    AcquisitionRequest, CredentialFileMetadata, FilesystemBoundary, FilesystemPort, PinnedEntry,
};
use wefton_state_ports::store::{
    AdvisoryLock, DurableCommit, InsertRecord, LockOptions, StatePorts, StorePort, StoredRecord,
    VersionedPatch,
};

pub fn fake_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "fake port: not reached by this test".to_string(),
        details: BTreeMap::new(),
    }
}

#[derive(Default)]
pub struct FakeStore {
    pub rows: Vec<StoredRecord>,
    pub fail_list: bool,
}

impl StorePort for FakeStore {
    fn commit_audited(
        &self,
        _changes: &[wefton_state_ports::store::AuditedChange],
        _obligations: &[wefton_state_ports::store::AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        Err(fake_error())
    }
    fn get(&self, _collection: &str, _id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        Err(fake_error())
    }
    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        if self.fail_list {
            return Err(fake_error());
        }
        if collection != "runtime-probes" {
            return Err(fake_error());
        }
        Ok(self.rows.iter().filter(|r| predicate(r)).cloned().collect())
    }
    fn insert(
        &self,
        _collection: &str,
        _record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        Err(fake_error())
    }
    fn update(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
        _mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        Err(fake_error())
    }
    fn update_many(
        &self,
        _collection: &str,
        _patches: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        Err(fake_error())
    }
    fn delete(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        Err(fake_error())
    }
    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        Err(fake_error())
    }
    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        Err(fake_error())
    }
    fn acquire_file_lock(
        &self,
        _lock_file: &Path,
        _options: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        Err(fake_error())
    }
}

#[derive(Default)]
pub struct FakeAudit;

impl AuditPort for FakeAudit {
    fn read_tail(
        &self,
        _limit: usize,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        Err(fake_error())
    }
    fn read_since(
        &self,
        _after_seq: u64,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        Err(fake_error())
    }
    fn append(
        &self,
        _event: &SanitizedAuditEvent,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditRecord, WeftonError> {
        Err(fake_error())
    }
    fn verify(
        &self,
        _options: &AuditVerifyOptions,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditVerification, WeftonError> {
        Err(fake_error())
    }
    fn archive(
        &self,
        _request: &AuditArchiveRequest,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditArchiveResult, WeftonError> {
        Err(fake_error())
    }
}

#[derive(Default)]
pub struct FakeFs {
    pub metadata: Option<CredentialFileMetadata>,
    pub queries: AtomicUsize,
}

impl FilesystemPort for FakeFs {
    fn credential_file_metadata(&self, _: &Path) -> Result<CredentialFileMetadata, WeftonError> {
        self.queries.fetch_add(1, Ordering::SeqCst);
        self.metadata.clone().ok_or_else(fake_error)
    }
    fn allocate_disposable_copy(
        &self,
        _source: &AcquisitionRequest,
        _cwd: &Path,
        _parent: &Path,
    ) -> Result<wefton_state_ports::filesystem::DisposableCopy, WeftonError> {
        Err(fake_error())
    }
    fn entry_stat(
        &self,
        _path: &Path,
    ) -> Result<wefton_state_ports::filesystem::EntryStat, WeftonError> {
        Err(fake_error())
    }
    fn real_path(&self, _path: &Path) -> Result<PathBuf, WeftonError> {
        Err(fake_error())
    }
    fn readable_dir(&self, _path: &Path) -> Result<bool, WeftonError> {
        Err(fake_error())
    }
    fn checked_path(
        &self,
        _path: &Path,
        _allow_missing: bool,
    ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        Err(fake_error())
    }
    fn acquire(
        &self,
        _request: &AcquisitionRequest,
    ) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
        Err(fake_error())
    }
}

#[derive(Default)]
pub struct FakeCred;

impl CredentialPort for FakeCred {
    fn save(
        &self,
        _context: &UsageLaunchContext,
        _value: &[u8],
    ) -> Result<DurableCommit<CredentialReference>, WeftonError> {
        Err(fake_error())
    }
    fn acquire(
        &self,
        _reference: &CredentialReference,
        _context: &UsageLaunchContext,
    ) -> Result<Box<dyn CredentialLease>, WeftonError> {
        Err(fake_error())
    }
}

#[derive(Default)]
pub struct FakeState {
    pub store: FakeStore,
    pub project: FakeStore,
    pub audit: FakeAudit,
    pub fs: FakeFs,
    pub cred: FakeCred,
}

impl StatePorts for FakeState {
    fn project_store(&self, _project_id: &str) -> Result<&dyn StorePort, WeftonError> {
        Ok(&self.project)
    }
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
        &self.cred
    }
}

#[derive(Default)]
pub struct FakeSignin;

impl SigninService for FakeSignin {
    fn earlier_login_store(
        &self,
        _runtime_id: &str,
    ) -> Result<Option<wefton_feature_ports::signin::LoginStoreRecord>, WeftonError> {
        Err(fake_error())
    }
    fn plan_login(
        &self,
        _runtime_id: &str,
    ) -> Result<wefton_feature_ports::signin::LoginPlan, WeftonError> {
        Err(fake_error())
    }
    fn login_status(
        &self,
        _runtime_id: &str,
    ) -> Result<wefton_feature_ports::signin::LoginStatus, WeftonError> {
        Err(fake_error())
    }
    fn credential_reference(
        &self,
        _runtime_id: &str,
    ) -> Result<wefton_feature_ports::signin::CredentialReference, WeftonError> {
        Err(fake_error())
    }
}

#[derive(Default)]
pub struct CountingProcess {
    pub spawns: AtomicUsize,
}

impl ProcessPort for CountingProcess {
    fn wait_exit(
        &self,
        _tree: &ProcessTreeIdentity,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<Option<wefton_execution_ports::process::ChildExit>, WeftonError> {
        Err(fake_error())
    }
    fn spawn_detached(
        &self,
        _request: &ProcessSpawnRequest,
    ) -> Result<ProcessTreeIdentity, WeftonError> {
        self.spawns.fetch_add(1, Ordering::SeqCst);
        Err(fake_error())
    }
    fn spawn(&self, _request: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        self.spawns.fetch_add(1, Ordering::SeqCst);
        Err(fake_error())
    }
    fn check_fresh_identity(
        &self,
        _request: &TreeLivenessRequest,
    ) -> Result<TreeLivenessResult, WeftonError> {
        Err(fake_error())
    }
    fn sample_activity(
        &self,
        _tree: &ProcessTreeIdentity,
    ) -> Result<ProcessActivitySample, WeftonError> {
        Err(fake_error())
    }
    fn close_tree(&self, _request: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> {
        Err(fake_error())
    }
}

pub struct FrozenClock(pub SystemTime);

impl ClockPort for FrozenClock {
    fn now(&self) -> SystemTime {
        self.0
    }
    fn sleep(&self, _ms: u64) {}
    fn reconcile_clock(
        &self,
        _: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        Err(fake_error())
    }
}

pub fn fronts_over(state: Arc<dyn wefton_state_ports::store::StatePorts>) -> SetupFronts {
    let operations = setup_operations(
        state.clone(),
        Arc::new(FakeSignin),
        Arc::new(CountingProcess::default()),
    );
    setup_fronts(state, Arc::new(operations), "tester".to_string())
}

pub fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

pub fn parse(
    words: &[&str],
) -> Result<(wefton_setup_rules::front_args::SetupFrontArgs, Vec<String>), WeftonError> {
    let argv: Vec<String> = words.iter().map(|w| w.to_string()).collect();
    parse_setup_args(&argv)
}

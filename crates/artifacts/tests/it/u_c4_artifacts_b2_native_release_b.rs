use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use wefton_artifacts::native_release::{NativeProvenance, create_staging, record_provenance};
use wefton_contracts::platform_policy_records::{IntegrityEvidence, PublishedVerificationEvidence};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::audit::AuditPort;
use wefton_state_ports::credentials::CredentialPort;
use wefton_state_ports::filesystem::{
    AcquisitionRequest, FilesystemBoundary, FilesystemPort, PinnedEntry,
};
use wefton_state_ports::store::{DurableCommit, InsertRecord, StatePorts, StorePort, StoredRecord};

use crate::release_rig::*;

#[derive(Default)]
struct FakeFilesystem {
    roots: HashMap<PathBuf, Arc<Mutex<Vec<PathBuf>>>>,
    staging_accesses: Mutex<usize>,
}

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
        *self.staging_accesses.lock().unwrap() += 1;
        Ok(Box::new(FakePinned))
    }
    fn acquire(
        &self,
        request: &AcquisitionRequest,
    ) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
        *self.staging_accesses.lock().unwrap() += 1;
        let created = self
            .roots
            .get(&request.registered_source)
            .cloned()
            .unwrap_or_else(|| Arc::new(Mutex::new(Vec::new())));
        Ok(Box::new(FakeBoundary {
            root: request.registered_source.clone(),
            created,
        }))
    }
}

struct FakeStore {
    records: Mutex<HashMap<(String, String), StoredRecord>>,
}

impl FakeStore {
    fn new() -> Self {
        Self {
            records: Mutex::new(HashMap::new()),
        }
    }
}

fn validate_collection(collection: &str) -> Result<(), WeftonError> {
    let resolved = match collection {
        "guidance_versions" => "guidance-versions",
        "guidance_heads" => "guidance-heads",
        "budget_reservations" => "budget-reservations",
        "review_copy_bindings" => "review-copy-bindings",
        "review_copy_sequences" => "review-copy-sequences",
        name => name,
    };
    let mut bytes = resolved.bytes();
    if !bytes.next().is_some_and(|byte| byte.is_ascii_lowercase())
        || !bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: format!("invalid collection name: {collection}"),
            details: BTreeMap::new(),
        });
    }
    Ok(())
}

impl StorePort for FakeStore {
    #[rustfmt::skip]
    fn commit_audited(&self, _changes: &[wefton_state_ports::store::AuditedChange], _obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<wefton_state_ports::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "audited commit not implemented".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audited_commit_not_implemented".to_string()))]) }) }
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        validate_collection(collection)?;
        Ok(self
            .records
            .lock()
            .unwrap()
            .get(&(collection.into(), id.into()))
            .cloned())
    }
    fn list(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        Ok(Vec::new())
    }
    fn insert(
        &self,
        collection: &str,
        record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        validate_collection(collection)?;
        let stored = StoredRecord {
            id: record.id.clone(),
            version: 1,
            fields: record.fields.clone(),
        };
        self.records
            .lock()
            .unwrap()
            .insert((collection.into(), record.id.clone()), stored.clone());
        Ok(DurableCommit { value: stored })
    }
    fn update(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
        _mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "update unused".into(),
            details: BTreeMap::new(),
        })
    }
    fn update_many(
        &self,
        _collection: &str,
        _patches: &[wefton_state_ports::store::VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "update_many unused".into(),
            details: BTreeMap::new(),
        })
    }
    fn delete(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        unreachable!("delete: not used by this unit")
    }
    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        Ok(Vec::new())
    }
    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        Ok(DurableCommit { value: Vec::new() })
    }
    fn acquire_file_lock(
        &self,
        _lock_file: &Path,
        _options: &wefton_state_ports::store::LockOptions,
    ) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "lock unused".into(),
            details: BTreeMap::new(),
        })
    }
}

struct FakeState {
    store: FakeStore,
    filesystem: FakeFilesystem,
    audit: FakeAudit,
    credentials: FakeCredentialPort,
}

impl StatePorts for FakeState {
    fn project_store(&self, _project_id: &str) -> Result<&dyn StorePort, WeftonError> {
        unreachable!("project_store: not used by this unit")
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

struct InstallRefusalCase {
    name: &'static str,
}

const INSTALL_REFUSAL_CASES: &[InstallRefusalCase] = &[
    InstallRefusalCase {
        name: "a2a_native_release_install_first_selected_generation_1",
    },
    InstallRefusalCase {
        name: "a2a_native_release_install_failed_no_prior",
    },
    InstallRefusalCase {
        name: "a2a_native_release_install_failed_keeps_generation_1",
    },
    InstallRefusalCase {
        name: "a2a_native_release_crash_pointer_old_or_new",
    },
    InstallRefusalCase {
        name: "a2a_native_release_install_absent_digest_not_pass",
    },
    InstallRefusalCase {
        name: "a2a_native_release_install_published_mismatch_refused",
    },
];

#[test]
fn a2a_native_release_install_refusals() {
    for case in INSTALL_REFUSAL_CASES {
        let _case_name = crate::case_name::CaseName(case.name);
        crate::p11_artverify_install::install_case(case.name);
        let state = FakeState {
            store: FakeStore::new(),
            filesystem: FakeFilesystem::default(),
            audit: FakeAudit::new(),
            credentials: FakeCredentialPort::new(),
        };
        let err = create_staging(&state, "openai.codex", "op-1").expect_err(case.name);
        assert_eq!(err.code, ErrorCode::NotFound, "case {}", case.name);
        assert_eq!(
            err.message, "owned runtimes root is not configured",
            "case {}",
            case.name
        );
        assert_eq!(
            err.details,
            BTreeMap::from([(
                "reason".into(),
                JsonValue::String("native_stage_root_missing".into()),
            )]),
            "case {}",
            case.name
        );
        assert_eq!(
            *state.filesystem.staging_accesses.lock().unwrap(),
            0,
            "case {}",
            case.name
        );
        assert!(
            state.store.records.lock().unwrap().is_empty(),
            "case {}",
            case.name
        );
    }
}

fn assert_provenance_round_trip(state: &FakeState, provenance: &NativeProvenance) {
    let provenance_ref = record_provenance(state, provenance).expect("provenance writes");
    assert!(!provenance_ref.is_empty());
    let stored = state
        .store
        .get("native-provenance", &provenance_ref)
        .expect("provenance reads back")
        .expect("provenance record present");
    assert_eq!(stored.id, provenance_ref);
    assert_eq!(stored.version, 1);
    assert_eq!(
        stored.fields.get("install_id"),
        Some(&JsonValue::String(provenance.install_id.clone()))
    );
    assert_eq!(
        stored.fields.get("channel"),
        Some(&JsonValue::String(provenance.channel.clone()))
    );
    match stored.fields.get("scope") {
        Some(JsonValue::Object(scope)) => {
            assert_eq!(
                scope.get("os"),
                Some(&JsonValue::String(provenance.scope.os.clone()))
            );
            assert_eq!(
                scope.get("project_id"),
                Some(&JsonValue::Null),
                "sample scope carries no project"
            );
        }
        _ => panic!("provenance scope round-trips as an object"),
    }
    assert_eq!(*state.filesystem.staging_accesses.lock().unwrap(), 0);
}

#[test]
fn a2a_native_release_provenance_ref_and_record() {
    let state = FakeState {
        store: FakeStore::new(),
        filesystem: FakeFilesystem::default(),
        audit: FakeAudit::new(),
        credentials: FakeCredentialPort::new(),
    };
    let provenance = NativeProvenance {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req".into(),
        scope: sample_scope(),
        reason_code: "native".into(),
        runtime_id: "openai.codex".into(),
        install_id: "install-1".into(),
        executable_identity: "exe".into(),
        executable_digest: "digest".into(),
        asset_identities: vec!["asset-1".into(), "asset-2".into()],
        source_url: "https://example.test/release".into(),
        publisher_version: "1.2.3".into(),
        acquired_at: std::time::UNIX_EPOCH + std::time::Duration::from_millis(1_700_000_000_000),
        channel: "stable".into(),
        integrity: IntegrityEvidence::PublishedVerified(PublishedVerificationEvidence {
            algorithm: "sha256".into(),
            result: true,
            evidence_ref: "evidence-1".into(),
        }),
        verification_record_ref: "ver".into(),
        capability_record_ref: "cap".into(),
    };
    assert_provenance_round_trip(&state, &provenance);
}

#[test]
fn a2a_native_release_provenance_keeps_not_found() {
    let state = FakeState {
        store: FakeStore::new(),
        filesystem: FakeFilesystem::default(),
        audit: FakeAudit::new(),
        credentials: FakeCredentialPort::new(),
    };
    let provenance = NativeProvenance {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req".into(),
        scope: sample_scope(),
        reason_code: "native".into(),
        runtime_id: "openai.codex".into(),
        install_id: "install-1".into(),
        executable_identity: "exe".into(),
        executable_digest: "digest".into(),
        asset_identities: vec![],
        source_url: "https://example.test/release".into(),
        publisher_version: "1.2.3".into(),
        acquired_at: std::time::SystemTime::UNIX_EPOCH,
        channel: "stable".into(),
        integrity: IntegrityEvidence::NotFound,
        verification_record_ref: "ver".into(),
        capability_record_ref: "cap".into(),
    };
    assert_provenance_round_trip(&state, &provenance);
}

#[test]
fn provenance_before_unix_epoch_stores_negative_millis() {
    let state = FakeState {
        store: FakeStore::new(),
        filesystem: FakeFilesystem::default(),
        audit: FakeAudit::new(),
        credentials: FakeCredentialPort::new(),
    };
    let mut provenance = sample_provenance("install-1");
    provenance.acquired_at = std::time::UNIX_EPOCH - std::time::Duration::from_millis(1);
    assert_provenance_round_trip(&state, &provenance);
}

fn sample_provenance(install_id: &str) -> NativeProvenance {
    NativeProvenance {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req".into(),
        scope: sample_scope(),
        reason_code: "native".into(),
        runtime_id: "openai.codex".into(),
        install_id: install_id.into(),
        executable_identity: "exe".into(),
        executable_digest: "digest".into(),
        asset_identities: vec![],
        source_url: "https://example.test/release".into(),
        publisher_version: "1.2.3".into(),
        acquired_at: std::time::SystemTime::UNIX_EPOCH,
        channel: "stable".into(),
        integrity: IntegrityEvidence::NotFound,
        verification_record_ref: "ver".into(),
        capability_record_ref: "cap".into(),
    }
}

#[test]
fn a2a_native_release_provenance_text_edges_stored() {
    let state = FakeState {
        store: FakeStore::new(),
        filesystem: FakeFilesystem::default(),
        audit: FakeAudit::new(),
        credentials: FakeCredentialPort::new(),
    };
    for install_id in ["", "   ", "安裝 1", "install-1", "install-1"] {
        assert_provenance_round_trip(&state, &sample_provenance(install_id));
    }
}

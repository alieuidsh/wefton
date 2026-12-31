//! The whole class: every steady-state open below the data folder goes
//! through the must-exist pin; none remakes a removed root, and first use
//! still creates what it needs.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::credentials::{CredentialLease, CredentialPort, CredentialReference};
use wefton_state_ports::filesystem::{
    AcquisitionRequest, DisposableCopy, EntryStat, FilesystemBoundary, FilesystemPort, PinnedEntry,
};
use wefton_state_ports::store::object_lease::{
    ObjectLeaseConfig, ObjectLeasePort, OwnerIdentityProbe, OwnerLiveness,
};
use wefton_state_ports::store::{DurableCommit, InsertRecord, StatePorts, StorePort};
use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
use wefton_storage::st_must_exist::{DATA_DIR_GONE, pin_data_dir};
use wefton_storage::st_store::object_lease::open_object_lease_service;
use wefton_storage::st_store::{
    FileStoreOptions, open_file_store, open_pinned_file_store, storage_state_ports,
};

struct Unused;
fn unused() -> WeftonError {
    WeftonError {
        code: ErrorCode::IntegrityFailure,
        message: "unused".into(),
        details: BTreeMap::new(),
    }
}
impl FilesystemPort for Unused {
    fn entry_stat(&self, _: &Path) -> Result<EntryStat, WeftonError> {
        Err(unused())
    }
    fn real_path(&self, _: &Path) -> Result<PathBuf, WeftonError> {
        Err(unused())
    }
    fn readable_dir(&self, _: &Path) -> Result<bool, WeftonError> {
        Err(unused())
    }
    fn checked_path(&self, _: &Path, _: bool) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        Err(unused())
    }
    fn acquire(&self, _: &AcquisitionRequest) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
        Err(unused())
    }
    fn allocate_disposable_copy(
        &self,
        _: &AcquisitionRequest,
        _: &Path,
        _: &Path,
    ) -> Result<DisposableCopy, WeftonError> {
        Err(unused())
    }
}
impl CredentialPort for Unused {
    fn save(
        &self,
        _: &wefton_contracts::usage_records::UsageLaunchContext,
        _: &[u8],
    ) -> Result<DurableCommit<CredentialReference>, WeftonError> {
        Err(unused())
    }
    fn acquire(
        &self,
        _: &CredentialReference,
        _: &wefton_contracts::usage_records::UsageLaunchContext,
    ) -> Result<Box<dyn CredentialLease>, WeftonError> {
        Err(unused())
    }
}

struct TestProbe;
impl OwnerIdentityProbe for TestProbe {
    fn current(&self) -> (u32, Option<SystemTime>) {
        (std::process::id(), None)
    }
    fn probe(&self, _: u32, _: Option<SystemTime>) -> OwnerLiveness {
        OwnerLiveness::Dead
    }
}

fn reason_of(error: &WeftonError) -> Option<&str> {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => Some(reason),
        _ => None,
    }
}

fn pinned_state(root: &Path) -> wefton_storage::st_store::StorageStatePorts {
    let pin = pin_data_dir(root).unwrap();
    storage_state_ports(
        open_pinned_file_store(
            &pin,
            FileStoreOptions {
                dir: root.to_path_buf(),
                lock_timeout: Duration::from_secs(10),
                max_cache_bytes: 0,
            },
        ),
        open_audit_log(AuditLogOptions {
            file: root.join("audit.jsonl"),
            lock_timeout: Duration::from_secs(10),
            max_segment_bytes: 5_242_880,
        }),
        Box::new(Unused),
        Box::new(Unused),
    )
}

const PROJECT: &str = "project_0123456789abcdef0123456789abcdef";

fn seed_project(state: &wefton_storage::st_store::StorageStatePorts) {
    state
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: PROJECT.into(),
                fields: BTreeMap::new(),
            },
        )
        .unwrap();
    state
        .project_store(PROJECT)
        .unwrap()
        .insert(
            "example",
            &InsertRecord {
                id: "one".into(),
                fields: BTreeMap::new(),
            },
        )
        .unwrap();
}

#[test]
fn removed_root_is_never_recreated_by_store_writes() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let state = pinned_state(&root);
    seed_project(&state);
    assert!(root.join("projects").join(PROJECT).join("locks").is_dir());
    std::fs::remove_dir_all(&root).unwrap();
    // The project read fails before any folder is touched; the daemon's
    // round check still reports the gone folder itself.
    let project = match state.project_store(PROJECT) {
        Ok(_) => panic!("a project open below a removed root must fail"),
        Err(error) => error,
    };
    assert_eq!(project.code, ErrorCode::NotFound);
    assert!(!root.exists(), "the removed root must stay gone");
    let write = state
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: "project_ffffffffffffffffffffffffffffffff".into(),
                fields: BTreeMap::new(),
            },
        )
        .unwrap_err();
    assert_eq!(write.code, ErrorCode::NotFound);
    assert_eq!(reason_of(&write), Some(DATA_DIR_GONE));
    assert!(!root.exists(), "the removed root must stay gone");
}

#[test]
fn removed_root_is_never_recreated_by_lease_writes() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let leases = root.join("object-leases");
    let service = open_object_lease_service(
        leases.clone(),
        ObjectLeaseConfig {
            ttl: Duration::from_secs(60),
            lock_timeout: Duration::from_secs(10),
        },
        Arc::new(wefton_process::clock::NativeClock),
        Arc::new(TestProbe),
    );
    let _held = service.take("first").unwrap();
    assert!(leases.is_dir());
    drop(_held);
    std::fs::remove_dir_all(&root).unwrap();
    let error = match service.take("second") {
        Ok(_) => panic!("a lease take below a removed root must fail"),
        Err(error) => error,
    };
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(reason_of(&error), Some(DATA_DIR_GONE));
    assert!(!root.exists(), "the removed root must stay gone");
}

#[test]
fn removed_root_is_never_recreated_by_audited_commit() {
    use wefton_state_ports::store::{AuditObligation, AuditedChange};
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let state = pinned_state(&root);
    seed_project(&state);
    std::fs::remove_dir_all(&root).unwrap();
    let event = wefton_state_ports::audit::sanitize_audit_event(
        "human",
        "test",
        &JsonValue::Null,
        &JsonValue::Null,
        &JsonValue::Object(BTreeMap::from([(
            "outboxKey".to_string(),
            JsonValue::String("audit.obligation/6565".to_string()),
        )])),
        &wefton_foundation::redact::held_value_registry(),
    )
    .unwrap();
    let error = state
        .store()
        .commit_audited(
            &[AuditedChange::Insert {
                collection: "projects".into(),
                record: InsertRecord {
                    id: "project_eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee".into(),
                    fields: BTreeMap::new(),
                },
            }],
            &[AuditObligation {
                key: "audit.obligation/6565".into(),
                after_seq: 0,
                event,
            }],
        )
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(reason_of(&error), Some(DATA_DIR_GONE));
    assert!(!root.exists(), "the removed root must stay gone");
}

#[test]
fn replaced_root_is_detected_by_the_pin() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let pin = pin_data_dir(&root).unwrap();
    pin.check().unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    let gone = pin.check().unwrap_err();
    assert_eq!(reason_of(&gone), Some(DATA_DIR_GONE));
    std::fs::create_dir(&root).unwrap();
    let replaced = pin.check().unwrap_err();
    assert_eq!(reason_of(&replaced), Some(DATA_DIR_GONE));
}

#[test]
fn missing_levels_below_an_existing_root_are_still_created() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let state = pinned_state(&root);
    seed_project(&state);
    assert!(root.join("projects").join(PROJECT).join("locks").is_dir());
    assert!(
        root.join("projects")
            .join(PROJECT)
            .join("wefton.db")
            .is_file()
    );
    let service = open_object_lease_service(
        root.join("object-leases"),
        ObjectLeaseConfig {
            ttl: Duration::from_secs(60),
            lock_timeout: Duration::from_secs(10),
        },
        Arc::new(wefton_process::clock::NativeClock),
        Arc::new(TestProbe),
    );
    let _held = service.take("first").unwrap();
    assert!(root.join("object-leases").is_dir());
}

#[test]
fn unpinned_first_use_still_creates_missing_parents() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("fresh").join("data");
    let store = open_file_store(FileStoreOptions {
        dir: root.clone(),
        lock_timeout: Duration::from_secs(10),
        max_cache_bytes: 0,
    });
    store
        .insert(
            "projects",
            &InsertRecord {
                id: PROJECT.into(),
                fields: BTreeMap::new(),
            },
        )
        .unwrap();
    assert!(root.join("wefton.db").is_file());
}

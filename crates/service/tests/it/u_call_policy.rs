use crate::harness::CaseOnPanic;
use wefton_policy_rules::perm_preset::{
    ApprovalMode, CallAccess, EffectivePermissionPolicy, PermissionPresetName,
};
use wefton_service::call_policy::{CallPolicy, call_policy_record_name, check_log_head_line};

#[test]
fn w227d_record_name_is_call_policy_id_json() {
    assert_eq!(call_policy_record_name("pol-1"), "call-policy-pol-1.json");
}

#[test]
fn w227d_check_log_head_line_has_id_and_access() {
    let policy = CallPolicy {
        id: "pol-1".to_string(),
        policy: EffectivePermissionPolicy {
            preset_name: PermissionPresetName::ReadOnly,
            network: None,
            approval: ApprovalMode::Ask,
            call_access: CallAccess::ReadOnly,
            stored: true,
        },
    };
    let line = check_log_head_line(&policy);
    assert_eq!(
        (
            line.starts_with("pol-1"),
            line.contains("read-only"),
            line.contains('\n')
        ),
        (true, true, false)
    );
}

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_service::call_policy::{
    call_policy_registry, enforce_call_path, lookup_call_policy, resolve_call_policy,
    write_call_policy_record,
};
use wefton_state_ports::{audit, credentials, filesystem, store};

type Result<T> = std::result::Result<T, WeftonError>;
type RecordedFiles = Arc<Mutex<Vec<(PathBuf, Vec<u8>)>>>;

fn unused<T>() -> Result<T> {
    Err(WeftonError {
        code: ErrorCode::Unsupported,
        message: String::new(),
        details: BTreeMap::new(),
    })
}
#[derive(Default)]
struct Fake {
    files: RecordedFiles,
}
impl store::StatePorts for Fake {
    fn store(&self) -> &dyn store::StorePort {
        self
    }
    fn audit(&self) -> &dyn audit::AuditPort {
        self
    }
    fn filesystem(&self) -> &dyn filesystem::FilesystemPort {
        self
    }
    fn credentials(&self) -> &dyn credentials::CredentialPort {
        self
    }
    fn project_store(&self, _: &str) -> Result<&dyn store::StorePort> {
        unused()
    }
}
impl audit::AuditPort for Fake {
    fn read_tail(&self, _: usize, _: &mut dyn FnMut(u64)) -> Result<Vec<audit::AuditRecord>> {
        unused()
    }
    fn read_since(&self, _: u64, _: &mut dyn FnMut(u64)) -> Result<Vec<audit::AuditRecord>> {
        unused()
    }
    fn append(
        &self,
        _: &audit::SanitizedAuditEvent,
        _: &mut dyn FnMut(u64),
    ) -> Result<audit::AuditRecord> {
        unused()
    }
    fn verify(
        &self,
        _: &audit::AuditVerifyOptions,
        _: &mut dyn FnMut(u64),
    ) -> Result<audit::AuditVerification> {
        unused()
    }
    fn archive(
        &self,
        _: &audit::AuditArchiveRequest,
        _: &mut dyn FnMut(u64),
    ) -> Result<audit::AuditArchiveResult> {
        unused()
    }
}
impl store::StorePort for Fake {
    fn commit_audited(
        &self,
        _: &[store::AuditedChange],
        _: &[store::AuditObligation],
    ) -> Result<store::DurableCommit<()>> {
        unused()
    }
    fn get(&self, _: &str, _: &str) -> Result<Option<store::StoredRecord>> {
        unused()
    }
    fn list(
        &self,
        _: &str,
        _: &dyn Fn(&store::StoredRecord) -> bool,
    ) -> Result<Vec<store::StoredRecord>> {
        unused()
    }
    fn insert(
        &self,
        _: &str,
        _: &store::InsertRecord,
    ) -> Result<store::DurableCommit<store::StoredRecord>> {
        unused()
    }
    fn update(
        &self,
        _: &str,
        _: &str,
        _: Option<u64>,
        _: &mut dyn FnMut(&mut store::StoredRecord) -> Result<Option<store::StoredRecord>>,
    ) -> Result<store::DurableCommit<store::StoredRecord>> {
        unused()
    }
    fn update_many(
        &self,
        _: &str,
        _: &[store::VersionedPatch],
    ) -> Result<store::DurableCommit<Vec<store::StoredRecord>>> {
        unused()
    }
    fn delete(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
    ) -> Result<store::DurableCommit<bool>> {
        unused()
    }
    fn prune(
        &self,
        _: &str,
        _: &dyn Fn(&store::StoredRecord) -> bool,
        _: bool,
    ) -> Result<Vec<String>> {
        unused()
    }
    fn archive_and_prune(
        &self,
        _: &str,
        _: &str,
        _: &dyn Fn(&store::StoredRecord) -> bool,
        _: &mut dyn FnMut(&store::StoredRecord) -> Result<store::InsertRecord>,
    ) -> Result<store::DurableCommit<Vec<String>>> {
        unused()
    }
    fn acquire_file_lock(
        &self,
        _: &Path,
        _: &store::LockOptions,
    ) -> Result<Box<dyn store::AdvisoryLock>> {
        unused()
    }
}
impl filesystem::FilesystemPort for Fake {
    fn allocate_disposable_copy(
        &self,
        _: &filesystem::AcquisitionRequest,
        _: &Path,
        _: &Path,
    ) -> Result<filesystem::DisposableCopy> {
        unused()
    }
    fn entry_stat(&self, _: &Path) -> Result<filesystem::EntryStat> {
        unused()
    }
    fn real_path(&self, _: &Path) -> Result<PathBuf> {
        unused()
    }
    fn readable_dir(&self, _: &Path) -> Result<bool> {
        unused()
    }
    fn checked_path(&self, _: &Path, _: bool) -> Result<Box<dyn filesystem::PinnedEntry>> {
        Ok(Box::new(Pinned))
    }
    fn acquire(
        &self,
        request: &filesystem::AcquisitionRequest,
    ) -> Result<Box<dyn filesystem::FilesystemBoundary>> {
        Ok(Box::new(Boundary {
            root: request.registered_source.clone(),
            files: self.files.clone(),
        }))
    }
}
impl credentials::CredentialPort for Fake {
    fn save(
        &self,
        _: &wefton_contracts::usage_records::UsageLaunchContext,
        _: &[u8],
    ) -> Result<store::DurableCommit<credentials::CredentialReference>> {
        unused()
    }
    fn acquire(
        &self,
        _: &credentials::CredentialReference,
        _: &wefton_contracts::usage_records::UsageLaunchContext,
    ) -> Result<Box<dyn credentials::CredentialLease>> {
        unused()
    }
}

fn identity() -> filesystem::EntryIdentity {
    filesystem::EntryIdentity {
        device: 1,
        inode: 1,
        birth_time: SystemTime::UNIX_EPOCH,
        kind: filesystem::EntryKind::Directory,
    }
}
struct Pinned;
impl filesystem::PinnedEntry for Pinned {
    fn identity(&self) -> Option<filesystem::EntryIdentity> {
        Some(identity())
    }
    fn check(&self) -> Result<()> {
        Ok(())
    }
    fn check_parents(&self) -> Result<()> {
        Ok(())
    }
    fn close(self: Box<Self>) -> Result<()> {
        Ok(())
    }
}
struct Entry;
impl filesystem::RenameDestination for Entry {}
impl filesystem::OwnedEntry for Entry {
    fn identity(&self) -> filesystem::EntryIdentity {
        identity()
    }
    fn write(&mut self, _: &[u8], _: u32) -> Result<()> {
        unused()
    }
    fn rename(&mut self, _: &mut dyn filesystem::RenameDestination) -> Result<()> {
        unused()
    }
    fn remove(self: Box<Self>) -> Result<()> {
        unused()
    }
}
struct Boundary {
    root: PathBuf,
    files: RecordedFiles,
}
impl filesystem::FilesystemBoundary for Boundary {
    fn new_child_destination(&self, _: &Path) -> Result<Box<dyn filesystem::RenameDestination>> {
        unused()
    }
    fn identity(&self) -> filesystem::EntryIdentity {
        identity()
    }
    fn validate_for_launch(&self) -> Result<()> {
        Ok(())
    }
    fn lease(
        &self,
        _: &Path,
        _: &filesystem::LeaseOptions,
    ) -> Result<Box<dyn filesystem::PinnedEntry>> {
        unused()
    }
    fn stat(&self, _: &Path) -> Result<Option<filesystem::EntryIdentity>> {
        unused()
    }
    fn list(&self, _: &Path) -> Result<Vec<PathBuf>> {
        unused()
    }
    fn read(&self, _: &Path) -> Result<Vec<u8>> {
        unused()
    }
    fn create_file(
        &self,
        path: &Path,
        bytes: &[u8],
        _: u32,
    ) -> Result<Box<dyn filesystem::OwnedEntry>> {
        self.files
            .lock()
            .unwrap()
            .push((self.root.join(path), bytes.to_vec()));
        Ok(Box::new(Entry))
    }
    fn create_directory(&self, _: &Path) -> Result<Box<dyn filesystem::OwnedEntry>> {
        unused()
    }
    fn read_link(&self, _: &Path) -> Result<Option<PathBuf>> {
        unused()
    }
    fn create_symlink(&self, _: &Path, _: &Path, _: bool) -> Result<()> {
        unused()
    }
    fn remove_link(&self, _: &Path) -> Result<()> {
        unused()
    }
    fn remove_tree(&self, _: &Path) -> Result<()> {
        unused()
    }
    fn acquire_owned(
        &self,
        _: &Path,
        _: &filesystem::EntryIdentity,
        _: &str,
    ) -> Result<Box<dyn filesystem::OwnedEntry>> {
        unused()
    }
    fn close(self: Box<Self>) -> Result<()> {
        Ok(())
    }
}
fn effective() -> EffectivePermissionPolicy {
    EffectivePermissionPolicy {
        preset_name: PermissionPresetName::ReadOnly,
        network: None,
        approval: ApprovalMode::Ask,
        call_access: CallAccess::ReadOnly,
        stored: true,
    }
}
#[test]
fn w227d_resolved_policy_is_found_by_id() {
    let mut registry = call_policy_registry(Arc::new(Fake::default()));
    let policy = resolve_call_policy(&mut registry, &effective()).unwrap();
    assert!(!policy.id.is_empty());
    assert_eq!(policy.policy.call_access, CallAccess::ReadOnly);
    let found = lookup_call_policy(&registry, &policy.id).unwrap().unwrap();
    assert_eq!(found.id, policy.id);
    assert_eq!(found.policy.call_access, CallAccess::ReadOnly);
}
#[test]
fn w227d_two_resolutions_get_distinct_ids() {
    let mut registry = call_policy_registry(Arc::new(Fake::default()));
    let a = resolve_call_policy(&mut registry, &effective()).unwrap();
    let b = resolve_call_policy(&mut registry, &effective()).unwrap();
    assert_ne!(a.id, b.id);
    assert_eq!(lookup_call_policy(&registry, &a.id).unwrap(), Some(a));
    assert_eq!(lookup_call_policy(&registry, &b.id).unwrap(), Some(b));
}
#[test]
fn w227d_lookup_unknown_id_returns_none() {
    let registry = call_policy_registry(Arc::new(Fake::default()));
    assert_eq!(lookup_call_policy(&registry, "missing-id").unwrap(), None);
}
#[test]
fn check_log_dir_cases() {
    struct Case {
        name: &'static str,
        dir: &'static str,
    }
    let cases: &[Case] = &[
        Case {
            name: "w227d_record_written_in_check_log_dir",
            dir: "check-log",
        },
        Case {
            name: "edge_dir_empty",
            dir: "",
        },
        Case {
            name: "edge_dir_whitespace",
            dir: "   ",
        },
        Case {
            name: "edge_dir_unknown",
            dir: "unknown-id",
        },
        Case {
            name: "edge_dir_punctuation",
            dir: "!@#$",
        },
        Case {
            name: "edge_dir_unicode",
            dir: "雪",
        },
    ];
    for case in cases {
        let _case_on_panic = CaseOnPanic(case.name);
        let fake = Arc::new(Fake::default());
        let registry = call_policy_registry(fake.clone());
        let policy = CallPolicy {
            id: "pol-1".into(),
            policy: effective(),
        };
        let dir = Path::new(case.dir);
        let expected = dir.join("call-policy-pol-1.json");
        assert_eq!(
            write_call_policy_record(&registry, &policy, dir).unwrap(),
            expected,
            "case {}",
            case.name
        );
        let files = fake.files.lock().unwrap();
        assert!(files.len() == 1, "one file (case {})", case.name);
        assert_eq!(files[0].0, expected, "case {}", case.name);
        assert_eq!(
            files[0].1,
            b"{\"policyId\":\"pol-1\",\"presetName\":\"read-only\",\"network\":null,\"approval\":\"ask\",\"access\":\"read-only\",\"stored\":true}\n",
            "case {}",
            case.name
        );
    }
}

#[test]
fn edge_name_cases() {
    struct Case {
        name: &'static str,
        input: &'static str,
    }
    let cases: &[Case] = &[
        Case {
            name: "edge_name_empty",
            input: "",
        },
        Case {
            name: "edge_name_whitespace",
            input: "   ",
        },
        Case {
            name: "edge_name_unknown",
            input: "unknown-id",
        },
        Case {
            name: "edge_name_punctuation",
            input: "!@#$",
        },
        Case {
            name: "edge_name_unicode",
            input: "雪",
        },
    ];
    for case in cases {
        let _case_on_panic = CaseOnPanic(case.name);
        let input = case.input;
        assert_eq!(
            call_policy_record_name(input),
            format!("call-policy-{input}.json"),
            "case {}",
            case.name
        );
    }
}

#[test]
fn edge_name_long() {
    let input = &"x".repeat(4096);
    assert_eq!(
        call_policy_record_name(input),
        format!("call-policy-{input}.json")
    );
}

#[test]
fn edge_lookup_empty() {
    let registry = call_policy_registry(Arc::new(Fake::default()));
    assert_eq!(lookup_call_policy(&registry, "").unwrap(), None);
}

#[test]
fn edge_lookup_whitespace() {
    let registry = call_policy_registry(Arc::new(Fake::default()));
    assert_eq!(lookup_call_policy(&registry, "   ").unwrap(), None);
}

#[test]
fn edge_lookup_punctuation() {
    let registry = call_policy_registry(Arc::new(Fake::default()));
    assert_eq!(lookup_call_policy(&registry, "!@#$").unwrap(), None);
}

#[test]
fn edge_lookup_long() {
    let registry = call_policy_registry(Arc::new(Fake::default()));
    assert_eq!(
        lookup_call_policy(&registry, &"x".repeat(4096)).unwrap(),
        None
    );
}

#[test]
fn edge_lookup_unicode() {
    let registry = call_policy_registry(Arc::new(Fake::default()));
    assert_eq!(lookup_call_policy(&registry, "雪").unwrap(), None);
}

#[test]
fn edge_dir_long() {
    let fake = Arc::new(Fake::default());
    let registry = call_policy_registry(fake.clone());
    let policy = CallPolicy {
        id: "pol-1".into(),
        policy: effective(),
    };
    let dir_name = "x".repeat(4096);
    let dir = Path::new(&dir_name);
    let expected = dir.join("call-policy-pol-1.json");
    assert_eq!(
        write_call_policy_record(&registry, &policy, dir).unwrap(),
        expected
    );
    let files = fake.files.lock().unwrap();
    assert!(files.len() == 1, "one file");
    assert_eq!(files[0].0, expected);
    assert_eq!(files[0].1, b"{\"policyId\":\"pol-1\",\"presetName\":\"read-only\",\"network\":null,\"approval\":\"ask\",\"access\":\"read-only\",\"stored\":true}\n");
}

#[test]
fn edge_lookup_registered_id() {
    let mut registry = call_policy_registry(Arc::new(Fake::default()));
    let policy = resolve_call_policy(&mut registry, &effective()).unwrap();
    assert_eq!(
        lookup_call_policy(&registry, &policy.id).unwrap(),
        Some(policy)
    );
}

#[test]
fn edge_head_cases() {
    struct Case {
        name: &'static str,
        id: &'static str,
    }
    let cases: &[Case] = &[
        Case {
            name: "edge_head_empty",
            id: "",
        },
        Case {
            name: "edge_head_whitespace",
            id: "   ",
        },
        Case {
            name: "edge_head_unknown",
            id: "unknown-id",
        },
        Case {
            name: "edge_head_punctuation",
            id: "!@#$",
        },
        Case {
            name: "edge_head_unicode",
            id: "雪",
        },
    ];
    for case in cases {
        let _case_on_panic = CaseOnPanic(case.name);
        let id = case.id;
        let policy = CallPolicy {
            id: id.to_string(),
            policy: effective(),
        };
        assert_eq!(
            check_log_head_line(&policy),
            format!("{id} read-only"),
            "case {}",
            case.name
        );
    }
}

#[test]
fn edge_head_long() {
    let id = &"x".repeat(4096);
    let policy = CallPolicy {
        id: id.to_string(),
        policy: effective(),
    };
    assert_eq!(check_log_head_line(&policy), format!("{id} read-only"));
}

#[test]
fn edge_resolve_absent_network() {
    let mut registry = call_policy_registry(Arc::new(Fake::default()));
    let policy = effective();
    assert_eq!(policy.network, None);
    assert_eq!(
        resolve_call_policy(&mut registry, &policy).unwrap().policy,
        policy
    );
}

use std::time::{Duration, UNIX_EPOCH};
use wefton_execution_ports::clock::ClockPort;
use wefton_feature_ports::policy::PolicyService;
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::store::StorePort;

#[derive(Default)]
struct ApprovalMemory(Mutex<BTreeMap<String, BTreeMap<String, store::StoredRecord>>>);
impl store::StorePort for ApprovalMemory {
    fn commit_audited(
        &self,
        _: &[store::AuditedChange],
        _: &[store::AuditObligation],
    ) -> Result<store::DurableCommit<()>> {
        unused()
    }
    fn get(&self, c: &str, id: &str) -> Result<Option<store::StoredRecord>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .get(c)
            .and_then(|rows| rows.get(id))
            .cloned())
    }
    fn list(
        &self,
        c: &str,
        p: &dyn Fn(&store::StoredRecord) -> bool,
    ) -> Result<Vec<store::StoredRecord>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .get(c)
            .into_iter()
            .flat_map(|rows| rows.values())
            .filter(|row| p(row))
            .cloned()
            .collect())
    }
    fn insert(
        &self,
        c: &str,
        r: &store::InsertRecord,
    ) -> Result<store::DurableCommit<store::StoredRecord>> {
        let row = store::StoredRecord {
            id: r.id.clone(),
            version: 1,
            fields: r.fields.clone(),
        };
        self.0
            .lock()
            .unwrap()
            .entry(c.into())
            .or_default()
            .insert(r.id.clone(), row.clone());
        Ok(store::DurableCommit { value: row })
    }
    fn update(
        &self,
        c: &str,
        id: &str,
        version: Option<u64>,
        f: &mut dyn FnMut(&mut store::StoredRecord) -> Result<Option<store::StoredRecord>>,
    ) -> Result<store::DurableCommit<store::StoredRecord>> {
        let mut db = self.0.lock().unwrap();
        let row = db
            .get_mut(c)
            .and_then(|rows| rows.get_mut(id))
            .ok_or_else(|| WeftonError {
                code: ErrorCode::NotFound,
                message: "missing record".into(),
                details: BTreeMap::new(),
            })?;
        if version.is_some_and(|v| v != row.version) {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "version conflict".into(),
                details: BTreeMap::new(),
            });
        }
        let mut draft = row.clone();
        let mut next = f(&mut draft)?.unwrap_or(draft);
        next.version = row.version.checked_add(1).ok_or_else(|| WeftonError {
            code: ErrorCode::InvalidInput,
            message: "version out of range".into(),
            details: BTreeMap::new(),
        })?;
        *row = next;
        Ok(store::DurableCommit { value: row.clone() })
    }
    fn update_many(
        &self,
        _: &str,
        _: &[store::VersionedPatch],
    ) -> Result<store::DurableCommit<Vec<store::StoredRecord>>> {
        unused()
    }
    fn delete(&self, _: &str, _: &str, _: Option<u64>) -> Result<store::DurableCommit<bool>> {
        unused()
    }
    fn prune(
        &self,
        _: &str,
        _: &dyn Fn(&store::StoredRecord) -> bool,
        _: bool,
    ) -> Result<Vec<String>> {
        unused()
    }
    fn archive_and_prune(
        &self,
        _: &str,
        _: &str,
        _: &dyn Fn(&store::StoredRecord) -> bool,
        _: &mut dyn FnMut(&store::StoredRecord) -> Result<store::InsertRecord>,
    ) -> Result<store::DurableCommit<Vec<String>>> {
        unused()
    }
    fn acquire_file_lock(
        &self,
        path: &Path,
        _: &store::LockOptions,
    ) -> Result<Box<dyn store::AdvisoryLock>> {
        assert_eq!(path, Path::new("locks/effect-authorization.lock"));
        Ok(Box::new(ApprovalLock))
    }
}

struct ApprovalLock;
#[rustfmt::skip]
impl store::AdvisoryLock for ApprovalLock {
    fn touch(&self) -> Result<()> { Ok(()) }
    fn release(self: Box<Self>) -> Result<()> { Ok(()) }
}

#[derive(Default)]
struct ApprovalAudit(Mutex<Vec<audit::AuditRecord>>);
impl audit::AuditPort for ApprovalAudit {
    fn read_tail(&self, limit: usize, _: &mut dyn FnMut(u64)) -> Result<Vec<audit::AuditRecord>> {
        let events = self.0.lock().unwrap();
        Ok(events
            .iter()
            .skip(events.len().saturating_sub(limit))
            .cloned()
            .collect())
    }
    fn read_since(&self, after: u64, _: &mut dyn FnMut(u64)) -> Result<Vec<audit::AuditRecord>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .iter()
            .filter(|event| event.seq > after)
            .cloned()
            .collect())
    }
    fn append(
        &self,
        event: &audit::SanitizedAuditEvent,
        _: &mut dyn FnMut(u64),
    ) -> Result<audit::AuditRecord> {
        let JsonValue::Object(fields) = audit::sanitized_audit_event_value(event) else {
            return unused();
        };
        let field = |key: &str| match fields.get(key) {
            Some(JsonValue::String(value)) => value.clone(),
            _ => String::new(),
        };
        let mut events = self.0.lock().unwrap();
        let seq = u64::try_from(events.len())
            .ok()
            .and_then(|n| n.checked_add(1))
            .ok_or_else(|| WeftonError {
                code: ErrorCode::InvalidInput,
                message: "sequence out of range".into(),
                details: BTreeMap::new(),
            })?;
        let record = audit::AuditRecord {
            seq,
            ts: UNIX_EPOCH,
            actor: field("actor"),
            action: field("action"),
            scope: fields.get("scope").cloned().unwrap_or(JsonValue::Null),
            correlation_id: fields
                .get("correlationId")
                .cloned()
                .unwrap_or(JsonValue::Null),
            data: fields.get("data").cloned().unwrap_or(JsonValue::Null),
            prev_hash: String::new(),
            hash: String::new(),
            raw: wefton_foundation::core_error::JsonValue::Null,
        };
        events.push(record.clone());
        Ok(record)
    }
    fn verify(
        &self,
        _: &audit::AuditVerifyOptions,
        _: &mut dyn FnMut(u64),
    ) -> Result<audit::AuditVerification> {
        unused()
    }
    fn archive(
        &self,
        _: &audit::AuditArchiveRequest,
        _: &mut dyn FnMut(u64),
    ) -> Result<audit::AuditArchiveResult> {
        unused()
    }
}

#[derive(Default)]
struct ApprovalPorts {
    store: ApprovalMemory,
    audit: ApprovalAudit,
    other: Fake,
}
impl store::StatePorts for ApprovalPorts {
    fn store(&self) -> &dyn store::StorePort {
        &self.store
    }
    fn audit(&self) -> &dyn audit::AuditPort {
        &self.audit
    }
    fn filesystem(&self) -> &dyn filesystem::FilesystemPort {
        &self.other
    }
    fn credentials(&self) -> &dyn credentials::CredentialPort {
        &self.other
    }
    fn project_store(&self, _: &str) -> Result<&dyn store::StorePort> {
        Ok(&self.store)
    }
}
struct ApprovalClock(Mutex<SystemTime>);
impl ClockPort for ApprovalClock {
    fn now(&self) -> SystemTime {
        *self.0.lock().unwrap()
    }
    fn sleep(&self, _: u64) {}
    fn reconcile_clock(
        &self,
        _: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult> {
        unused()
    }
}
fn approval_fixture() -> (
    wefton_service::call_policy::PolicyDecisions,
    Arc<ApprovalPorts>,
    Arc<ApprovalClock>,
) {
    let ports = Arc::new(ApprovalPorts::default());
    ports
        .store
        .insert(
            "projects",
            &store::InsertRecord {
                id: "P".into(),
                fields: BTreeMap::new(),
            },
        )
        .unwrap();
    let held = Arc::new(wefton_foundation::redact::held_value_registry());
    let approvals = wefton_service::approval_store::approval_store(ports.clone(), held.clone());
    let writer = wefton_service::guarded_write::guarded_writer(
        ports.clone(),
        wefton_service::guarded_write::guard_registry(),
        held,
    );
    let calls = call_policy_registry(ports.clone());
    let clock = Arc::new(ApprovalClock(Mutex::new(
        UNIX_EPOCH
            .checked_add(Duration::from_secs(1_700_000_000))
            .expect("fixed time in range"),
    )));
    let policy =
        wefton_service::call_policy::policy_decisions(approvals, writer, calls, clock.clone());
    (policy, ports, clock)
}

#[test]
fn policy_request_approval_stamps_from_clock() {
    let (policy, ports, _) = approval_fixture();
    let JsonValue::Object(approval) = policy
        .request_approval(
            "P",
            "human:A",
            "file_delete",
            Some("build/out"),
            "reason",
            60_000,
        )
        .unwrap()
    else {
        panic!("approval object")
    };
    let expected_created = JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(
        1_700_000_000_000,
    ));
    assert!(
        approval.get("createdAt") == Some(&expected_created),
        "createdAt"
    );
    let expected_expires = JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(
        1_700_000_060_000,
    ));
    assert!(
        approval.get("expiresAt") == Some(&expected_expires),
        "expiresAt"
    );
    let Some(JsonValue::String(id)) = approval.get("id") else {
        panic!("approval id")
    };
    let stored = ports.store.get("approvals", id).unwrap().unwrap();
    assert!(
        stored.fields.get("createdAt")
            == Some(&JsonValue::String("2023-11-14T22:13:20.000Z".into())),
        "stored createdAt"
    );
    assert!(
        stored.fields.get("expiresAt")
            == Some(&JsonValue::String("2023-11-14T22:14:20.000Z".into())),
        "stored expiresAt"
    );
}

#[test]
fn policy_decide_after_expiry_denies() {
    let (policy, ports, clock) = approval_fixture();
    let JsonValue::Object(approval) = policy
        .request_approval(
            "P",
            "human:A",
            "file_delete",
            Some("build/out"),
            "reason",
            1_000,
        )
        .unwrap()
    else {
        panic!("approval object")
    };
    let Some(JsonValue::String(id)) = approval.get("id") else {
        panic!("approval id")
    };
    let later = clock
        .now()
        .checked_add(Duration::from_millis(1_001))
        .expect("fixed time in range");
    *clock.0.lock().unwrap() = later;
    let error = policy
        .decide_approval(id, "human:A", "approved")
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::ApprovalRequired);
    assert!(
        error.message == "approval expired; request a new one",
        "unexpected approval error message"
    );
    let stored = ports.store.get("approvals", id).unwrap().unwrap();
    assert_eq!(
        stored.fields.get("decision"),
        Some(&JsonValue::String("EXPIRED".into()))
    );
}

#[test]
fn policy_decide_before_expiry_approves() {
    let (policy, ports, clock) = approval_fixture();
    let JsonValue::Object(approval) = policy
        .request_approval(
            "P",
            "human:A",
            "file_delete",
            Some("build/out"),
            "reason",
            1_000,
        )
        .unwrap()
    else {
        panic!("approval object")
    };
    let Some(JsonValue::String(id)) = approval.get("id") else {
        panic!("approval id")
    };
    let later = clock
        .now()
        .checked_add(Duration::from_millis(999))
        .expect("fixed time in range");
    *clock.0.lock().unwrap() = later;
    let JsonValue::Object(decided) = policy.decide_approval(id, "human:A", "approved").unwrap()
    else {
        panic!("approval object")
    };
    assert_eq!(
        decided.get("decision"),
        Some(&JsonValue::String("APPROVED".into()))
    );
    let stored = ports.store.get("approvals", id).unwrap().unwrap();
    assert_eq!(
        stored.fields.get("decision"),
        Some(&JsonValue::String("APPROVED".into()))
    );
}

#[test]
fn edge_enforce_write_refused() {
    let mut registry = call_policy_registry(Arc::new(Fake::default()));
    let policy = resolve_call_policy(&mut registry, &effective()).unwrap();
    let error = enforce_call_path(&policy, Path::new("workspace/file"), true).unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert!(
        error.details.get("reason")
            == Some(&wefton_foundation::core_error::JsonValue::String(
                "read_only".to_string()
            )),
        "unexpected refusal reason"
    );
    assert!(
        error.message == "launch refused: the project is read-only",
        "unexpected refusal message"
    );
}

#[test]
fn edge_enforce_write_permitted_control() {
    let mut registry = call_policy_registry(Arc::new(Fake::default()));
    let mut effective = effective();
    effective.call_access = CallAccess::WorkspaceWrite;
    let policy = resolve_call_policy(&mut registry, &effective).unwrap();
    assert_eq!(
        enforce_call_path(&policy, Path::new("workspace/file"), true),
        Ok(())
    );
}

#[test]
fn edge_enforce_read_permitted() {
    let mut registry = call_policy_registry(Arc::new(Fake::default()));
    let policy = resolve_call_policy(&mut registry, &effective()).unwrap();
    assert_eq!(
        enforce_call_path(&policy, Path::new("workspace/file"), false),
        Ok(())
    );
}

#[test]
fn policy_presets_is_not_supported() {
    let (policy, _, _) = approval_fixture();
    let error = match policy.presets() {
        Err(error) => error,
        Ok(_) => panic!("expected unsupported error"),
    };
    assert!(error.code == ErrorCode::Unsupported, "error code");
    assert!(error.message == "not supported", "error message");
    assert!(error.details == BTreeMap::new(), "error details (no kind)");
}

#[test]
fn policy_approval_is_not_supported() {
    let (policy, _, _) = approval_fixture();
    let error = match policy.approval("action") {
        Err(error) => error,
        Ok(_) => panic!("expected unsupported error"),
    };
    assert!(error.code == ErrorCode::Unsupported, "error code");
    assert!(error.message == "not supported", "error message");
    assert!(error.details == BTreeMap::new(), "error details (no kind)");
}

#[test]
fn policy_guard_is_not_supported() {
    let (policy, _, _) = approval_fixture();
    let error = match policy.guard("action") {
        Err(error) => error,
        Ok(_) => panic!("expected unsupported error"),
    };
    assert!(error.code == ErrorCode::Unsupported, "error code");
    assert!(error.message == "not supported", "error message");
    assert!(error.details == BTreeMap::new(), "error details (no kind)");
}

#[test]
fn policy_call_policy_is_not_supported() {
    let (policy, _, _) = approval_fixture();
    let error = match policy.call_policy("preset") {
        Err(error) => error,
        Ok(_) => panic!("expected unsupported error"),
    };
    assert!(error.code == ErrorCode::Unsupported, "error code");
    assert!(error.message == "not supported", "error message");
    assert!(error.details == BTreeMap::new(), "error details (no kind)");
}

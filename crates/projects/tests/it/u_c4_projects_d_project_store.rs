#[path = "u_c4_projects_d_project_store_stubs.rs"]
pub(crate) mod stubs;
pub(crate) use self::stubs::{GitPorts, StubSyncProbe, stub_sync_inputs};

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_contracts::platform_policy_records::{ClockReconcileResult, OperationClock};
use wefton_contracts::usage_records::{RuntimeCapabilityRecord, UsageBinding, UsageLaunchContext};
use wefton_execution_ports::clock::ClockPort;
use wefton_feature_ports::agents::{
    AdmittedWorkSummary, AgentLockHandle, AgentLockRequest, AgentService,
};
use wefton_feature_ports::projects::{EnvironmentSelection, ProjectService, SandboxSetRequest};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_projects::project_store::{
    ChecksSetRequest, ProjectStore, get_project, project_limits, project_store, set_project_checks,
    set_project_limits, set_project_sandbox, show_project_sandbox,
};
use wefton_state_ports::audit::{
    AuditArchiveRequest, AuditArchiveResult, AuditPort, AuditRecord, AuditVerification,
    AuditVerifyOptions, SanitizedAuditEvent,
};
use wefton_state_ports::credentials::{CredentialLease, CredentialPort, CredentialReference};
use wefton_state_ports::filesystem::{
    AcquisitionRequest, EntryStat, FilesystemBoundary, FilesystemPort, PinnedEntry,
};
use wefton_state_ports::store::{
    AdvisoryLock, DurableCommit, InsertRecord, LockOptions, StatePorts, StorePort, StoredRecord,
    VersionedPatch,
};

const ALPHA: &str = "proj_11111111111111111111111111111111";
const BETA: &str = "proj_22222222222222222222222222222222";
const ALPHA_AT: &str = "2026-01-01T00:00:00.000Z";
const BETA_AT: &str = "2026-01-02T00:00:00.000Z";
const ALPHA_SECONDS: u64 = 1_767_225_600;

fn unused(what: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: format!("fixture: {what} is not used by these tests"),
        details: BTreeMap::new(),
    }
}

type StoredRow = (String, u64, BTreeMap<String, JsonValue>);

#[derive(Default)]
struct FakeStore {
    rows: Mutex<Vec<StoredRow>>,
    patch_on_lock: std::sync::atomic::AtomicBool,
    audited: Mutex<Vec<String>>,
}

impl FakeStore {
    fn seed(&self, id: &str, fields: BTreeMap<String, JsonValue>) {
        self.rows
            .lock()
            .expect("fixture lock")
            .push((id.to_string(), 1, fields));
    }

    fn snapshot(&self) -> Vec<StoredRecord> {
        self.rows
            .lock()
            .expect("fixture lock")
            .iter()
            .map(|(id, version, fields)| StoredRecord {
                id: id.clone(),
                version: *version,
                fields: fields.clone(),
            })
            .collect()
    }
}

impl StorePort for FakeStore {
    fn commit_audited_at_head(
        &self,
        changes: &[wefton_state_ports::store::AuditedChange],
        obligations: &[wefton_state_ports::store::AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        let event = obligations
            .first()
            .map(|o| wefton_state_ports::audit::sanitized_audit_event_value(&o.event));
        // Every audited commit records its line: the change and the line are
        // one step, so one is never seen without the other.
        if let Some(JsonValue::Object(fields)) = &event
            && let Some(JsonValue::String(action)) = fields.get("action")
        {
            self.audited
                .lock()
                .expect("fixture lock")
                .push(action.clone());
        }
        if let Some(JsonValue::Object(fields)) = &event
            && fields.get("action") == Some(&text("project.open"))
            && fields.get("actor") == Some(&text("human:review-open-test"))
        {
            let JsonValue::Object(data) = &fields["data"] else {
                panic!("audit data")
            };
            let [wefton_state_ports::store::AuditedChange::Insert { record, .. }] = changes else {
                panic!("expected insert")
            };
            let from_mod = matches!(record.fields.get("policy"), Some(JsonValue::Object(map)) if map.contains_key("mod"));
            assert_eq!(
                data.get("reviewMode"),
                Some(&text(if from_mod { "standard" } else { "off" }))
            );
            self.seed(&record.id, record.fields.clone());
            return Ok(DurableCommit { value: () });
        }
        if let Some(JsonValue::Object(fields)) = &event
            && fields.get("action") == Some(&text("policy.mod_set"))
            && fields.get("actor") == Some(&text("human:review-mod-test"))
        {
            let JsonValue::Object(data) = &fields["data"] else {
                panic!("audit data")
            };
            assert_eq!(data.get("beforeReviewMode"), Some(&text("standard")));
            assert_eq!(data.get("afterReviewMode"), Some(&text("standard")));
            let [wefton_state_ports::store::AuditedChange::Replace { collection, record }] =
                changes
            else {
                panic!("expected replace")
            };
            self.update(collection, &record.id, Some(record.version), &mut |row| {
                row.fields = record.fields.clone();
                Ok(None)
            })?;
            return Ok(DurableCommit { value: () });
        }
        if let Some(JsonValue::Object(fields)) = &event
            && fields.get("action") == Some(&text("policy.review_mode_set"))
            && matches!(fields.get("actor"), Some(JsonValue::String(actor)) if actor.starts_with("human:review-before-"))
        {
            let JsonValue::Object(data) = &fields["data"] else {
                panic!("audit data")
            };
            assert_eq!(data.get("before"), Some(&text("standard")));
            assert_eq!(data.get("after"), Some(&text("standard")));
            let [wefton_state_ports::store::AuditedChange::Replace { collection, record }] =
                changes
            else {
                panic!("expected replace")
            };
            self.update(collection, &record.id, Some(record.version), &mut |row| {
                row.fields = record.fields.clone();
                Ok(None)
            })?;
            return Ok(DurableCommit { value: () });
        }
        if matches!(event, Some(JsonValue::Object(fields)) if fields.get("actor") == Some(&text("human:audit-unavailable")))
        {
            return Err(unused("audited commit"));
        }
        if matches!(event, Some(JsonValue::Object(fields)) if fields.get("action") == Some(&text("policy.review_mode_migrated")))
        {
            let [wefton_state_ports::store::AuditedChange::Replace { collection, record }] =
                changes
            else {
                return Err(unused("audited changes"));
            };
            self.update(collection, &record.id, Some(record.version), &mut |row| {
                row.fields = record.fields.clone();
                Ok(None)
            })?;
            return Ok(DurableCommit { value: () });
        }
        // Every other project change commits record + audit line as one step:
        // apply the change; the obligation is durable with it, so the audit
        // port is never touched here (a failing audit still commits).
        let [change] = changes else {
            return Err(unused("audited changes"));
        };
        match change {
            wefton_state_ports::store::AuditedChange::Insert { record, .. } => {
                self.seed(&record.id, record.fields.clone());
            }
            wefton_state_ports::store::AuditedChange::Replace { collection, record } => {
                self.update(collection, &record.id, Some(record.version), &mut |row| {
                    row.fields = record.fields.clone();
                    Ok(None)
                })?;
            }
            wefton_state_ports::store::AuditedChange::Delete {
                collection,
                id,
                version,
            } => {
                self.delete(collection, id, Some(*version))?;
            }
            wefton_state_ports::store::AuditedChange::Fence { .. } => {
                return Err(unused("audited fence"));
            }
        }
        Ok(DurableCommit { value: () })
    }
    #[rustfmt::skip]
    fn commit_audited(&self, _changes: &[wefton_state_ports::store::AuditedChange], _obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<wefton_state_ports::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "audited commit not implemented".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audited_commit_not_implemented".to_string()))]) }) }
    fn get(&self, _collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        Ok(self.snapshot().into_iter().find(|record| record.id == id))
    }
    fn list(
        &self,
        _collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        Ok(self
            .snapshot()
            .into_iter()
            .filter(|record| predicate(record))
            .collect())
    }
    fn insert(
        &self,
        _collection: &str,
        _record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        // Opens commit record + audit line as one step (commit_audited_at_head
        // above); nothing lands through a bare insert.
        Err(unused("StorePort::insert"))
    }
    fn update(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
        mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        if collection != "projects" {
            return Err(unused("StorePort::update collection"));
        }
        let mut rows = self.rows.lock().expect("fixture lock");
        let Some(index) = rows.iter().position(|(row_id, _, _)| row_id == id) else {
            return Err(WeftonError {
                code: ErrorCode::NotFound,
                message: "fixture project not found".to_string(),
                details: BTreeMap::new(),
            });
        };
        let (_, version, fields) = &mut rows[index];
        if expected_version.is_some_and(|expected| expected != *version) {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "fixture version conflict".to_string(),
                details: BTreeMap::new(),
            });
        }
        let mut record = StoredRecord {
            id: id.to_string(),
            version: *version,
            fields: fields.clone(),
        };
        let replacement = mutator(&mut record)?;
        let mut committed = replacement.unwrap_or(record);
        committed.version = version.checked_add(1).ok_or_else(|| WeftonError {
            code: ErrorCode::Conflict,
            message: "fixture version exhausted".to_string(),
            details: BTreeMap::new(),
        })?;
        *version = committed.version;
        *fields = committed.fields.clone();
        Ok(DurableCommit { value: committed })
    }
    fn update_many(
        &self,
        _collection: &str,
        _patches: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        Err(unused("StorePort::update_many"))
    }
    fn delete(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        if collection != "projects" {
            return Err(unused("delete collection"));
        }
        let mut rows = self.rows.lock().unwrap();
        if let Some(index) = rows.iter().position(|(row_id, _, _)| row_id == id) {
            if expected_version.is_some_and(|version| version != rows[index].1) {
                return Err(unused("delete version"));
            }
            rows.remove(index);
            Ok(DurableCommit { value: true })
        } else {
            Ok(DurableCommit { value: false })
        }
    }
    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        Err(unused("StorePort::prune"))
    }
    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        Err(unused("StorePort::archive_and_prune"))
    }
    fn acquire_file_lock(
        &self,
        _lock_file: &std::path::Path,
        _options: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        if self.patch_on_lock.swap(false, Ordering::SeqCst) {
            let mut rows = self.rows.lock().unwrap();
            let (_, version, fields) = rows.iter_mut().find(|row| row.0 == ALPHA).unwrap();
            fields.insert(
                "policy".into(),
                object(&[(
                    "limits",
                    object(&[("session", object(&[("stall_minutes", number(5))]))]),
                )]),
            );
            *version += 1;
        }
        assert_eq!(
            _lock_file,
            std::path::Path::new("locks/effect-authorization.lock")
        );
        Ok(Box::new(FakeAuthorityLock))
    }
}

struct FakeAuthorityLock;
impl AdvisoryLock for FakeAuthorityLock {
    fn touch(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

pub(crate) struct FakeAudit;

pub(crate) struct FakeFailAudit;

impl AuditPort for FakeFailAudit {
    fn read_tail(
        &self,
        _limit: usize,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        Err(unused("AuditPort::read_tail"))
    }
    fn read_since(
        &self,
        _after_seq: u64,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        Err(unused("AuditPort::read_since"))
    }
    fn append(
        &self,
        _event: &SanitizedAuditEvent,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditRecord, WeftonError> {
        Err(unused("AuditPort::append"))
    }
    fn verify(
        &self,
        _options: &AuditVerifyOptions,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditVerification, WeftonError> {
        Err(unused("AuditPort::verify"))
    }
    fn archive(
        &self,
        _request: &AuditArchiveRequest,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditArchiveResult, WeftonError> {
        Err(unused("AuditPort::archive"))
    }
}

impl AuditPort for FakeAudit {
    fn read_tail(
        &self,
        _limit: usize,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        Err(unused("AuditPort::read_tail"))
    }
    fn read_since(
        &self,
        _after_seq: u64,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        Err(unused("AuditPort::read_since"))
    }
    fn append(
        &self,
        _event: &SanitizedAuditEvent,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditRecord, WeftonError> {
        let event = wefton_state_ports::audit::sanitized_audit_event_value(_event);
        if let JsonValue::Object(fields) = &event
            && fields.get("actor") == Some(&JsonValue::String("human:review-open-test".into()))
        {
            let JsonValue::Object(data) = &fields["data"] else {
                panic!("audit data")
            };
            assert_eq!(data.get("reviewMode"), Some(&text("off")));
            return Ok(AuditRecord {
                seq: 1,
                ts: UNIX_EPOCH,
                actor: "human:review-open-test".into(),
                action: "project.open".into(),
                scope: JsonValue::Null,
                correlation_id: JsonValue::Null,
                data: JsonValue::Object(data.clone()),
                prev_hash: String::new(),
                hash: String::new(),
                raw: JsonValue::Null,
            });
        }
        // The person-only weaken tests' actor is accepted only for its own
        // emits: a bare word pins the rejection of the mod emit.
        if let JsonValue::Object(fields) = &event
            && matches!(fields.get("actor"), Some(JsonValue::String(actor)) if {
                actor == "human:rollback-test"
                    || actor == "system:review-mode-migration"
                    || actor.starts_with("model:")
                    || (actor == "human:tester"
                        && matches!(fields.get("action"), Some(JsonValue::String(action)) if action == "project.sandbox.set" || action == "policy.checks_set"))
            })
        {
            return Ok(AuditRecord {
                seq: 1,
                ts: UNIX_EPOCH,
                actor: "test".into(),
                action: "test".into(),
                scope: JsonValue::Null,
                correlation_id: JsonValue::Null,
                data: JsonValue::Null,
                prev_hash: String::new(),
                hash: String::new(),
                raw: JsonValue::Null,
            });
        }
        Err(unused("AuditPort::append"))
    }
    fn verify(
        &self,
        _options: &AuditVerifyOptions,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditVerification, WeftonError> {
        Err(unused("AuditPort::verify"))
    }
    fn archive(
        &self,
        _request: &AuditArchiveRequest,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditArchiveResult, WeftonError> {
        Err(unused("AuditPort::archive"))
    }
}

pub(crate) struct FakeFs;

impl FilesystemPort for FakeFs {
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
    fn checked_path(
        &self,
        _path: &std::path::Path,
        _allow_missing: bool,
    ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        Err(unused("FilesystemPort::checked_path"))
    }
    fn acquire(
        &self,
        _request: &AcquisitionRequest,
    ) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
        Err(unused("FilesystemPort::acquire"))
    }
    fn entry_stat(&self, _path: &std::path::Path) -> Result<EntryStat, WeftonError> {
        Err(unused("FilesystemPort::entry_stat"))
    }
    fn real_path(&self, _path: &std::path::Path) -> Result<std::path::PathBuf, WeftonError> {
        Err(unused("FilesystemPort::real_path"))
    }
    fn readable_dir(&self, _path: &std::path::Path) -> Result<bool, WeftonError> {
        Err(unused("FilesystemPort::readable_dir"))
    }
}

struct FakeCreds;

impl CredentialPort for FakeCreds {
    fn save(
        &self,
        _context: &UsageLaunchContext,
        _value: &[u8],
    ) -> Result<DurableCommit<CredentialReference>, WeftonError> {
        Err(unused("CredentialPort::save"))
    }
    fn acquire(
        &self,
        _reference: &CredentialReference,
        _context: &UsageLaunchContext,
    ) -> Result<Box<dyn CredentialLease>, WeftonError> {
        Err(unused("CredentialPort::acquire"))
    }
}

pub(crate) struct FakeState<F = FakeFs, A = FakeAudit> {
    store: FakeStore,
    audit: A,
    fs: F,
    creds: FakeCreds,
}

impl<F: FilesystemPort, A: AuditPort> StatePorts for FakeState<F, A> {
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
        Err(unused("StatePorts::project_store"))
    }
}

struct FakeClock {
    reads: AtomicUsize,
}

impl ClockPort for FakeClock {
    fn now(&self) -> SystemTime {
        self.reads.fetch_add(1, Ordering::SeqCst);
        alpha_time()
    }
    fn sleep(&self, _ms: u64) {}
    fn reconcile_clock(
        &self,
        _clock: &OperationClock,
    ) -> Result<ClockReconcileResult, WeftonError> {
        Err(unused("ClockPort::reconcile_clock"))
    }
}

#[derive(Default)]
pub(crate) struct FakeAgents {
    leader: Option<String>,
    copy_worker: Mutex<Option<JsonValue>>,
    copy_peers: Mutex<Vec<JsonValue>>,
}

impl AgentService for FakeAgents {
    fn roster(&self, _project_id: &str) -> Result<Vec<UsageBinding>, WeftonError> {
        Ok(Vec::new())
    }
    fn current_leader(&self, _project_id: &str) -> Result<Option<String>, WeftonError> {
        Ok(self.leader.clone())
    }
    fn admitted_work(&self, _project_id: &str) -> Result<Vec<AdmittedWorkSummary>, WeftonError> {
        Ok(Vec::new())
    }
    fn bindings(&self, _project_id: &str) -> Result<Vec<UsageBinding>, WeftonError> {
        Ok(Vec::new())
    }
    fn capabilities(&self, _runtime_id: &str) -> Result<Vec<RuntimeCapabilityRecord>, WeftonError> {
        Ok(Vec::new())
    }
    fn wait_agent_lock(
        &self,
        _request: &AgentLockRequest,
        _wait: Duration,
    ) -> Result<Box<dyn AgentLockHandle>, WeftonError> {
        Err(unused("AgentService::wait_agent_lock"))
    }
    fn get_agent(&self, _agent_id: &str) -> Result<JsonValue, WeftonError> {
        self.copy_worker
            .lock()
            .expect("fixture worker")
            .clone()
            .ok_or_else(|| unused("AgentService::get_agent"))
    }
    fn resolve_agent_id(
        &self,
        _reference: &str,
        _project_id: Option<&str>,
    ) -> Result<String, WeftonError> {
        Err(unused("AgentService::resolve_agent_id"))
    }
    fn list_agent_rows(
        &self,
        _project_id: &str,
        _status: Option<&str>,
        _role: Option<&str>,
        _all: bool,
    ) -> Result<Vec<JsonValue>, WeftonError> {
        let Some(JsonValue::Object(mut worker)) = self.copy_worker.lock().unwrap().clone() else {
            return Err(unused("AgentService::list_agent_rows"));
        };
        worker.insert(
            "sharedWorktreeWith".into(),
            JsonValue::Array(self.copy_peers.lock().unwrap().clone()),
        );
        Ok(vec![JsonValue::Object(worker)])
    }
    fn spawn_agent(
        &self,
        _request: &wefton_feature_ports::agents::SpawnRequest,
    ) -> Result<JsonValue, WeftonError> {
        Err(unused("AgentService::spawn_agent"))
    }
    fn retire_agent(
        &self,
        _request: &wefton_feature_ports::agents::RetireRequest,
    ) -> Result<Vec<JsonValue>, WeftonError> {
        Err(unused("AgentService::retire_agent"))
    }
    fn get_agent_refs(&self, _agent_id: &str) -> Result<Vec<JsonValue>, WeftonError> {
        Err(unused("AgentService::get_agent_refs"))
    }
    fn inspect_agent(&self, _agent_id: &str, _limit: u32) -> Result<JsonValue, WeftonError> {
        Err(unused("AgentService::inspect_agent"))
    }
    fn leader_status(&self, _project_id: &str) -> Result<JsonValue, WeftonError> {
        Err(unused("AgentService::leader_status"))
    }
    fn transfer_leadership(
        &self,
        _project_id: &str,
        _actor: &str,
        _target_agent_id: &str,
        _expected_epoch: u64,
    ) -> Result<JsonValue, WeftonError> {
        Err(unused("AgentService::transfer_leadership"))
    }
    fn insights_for(
        &self,
        _project_id: &str,
        _actor: &str,
        _since: Option<&str>,
        _group_by: &[String],
        _min_sample: u64,
    ) -> Result<JsonValue, WeftonError> {
        Err(unused("AgentService::insights_for"))
    }
    fn say_agent(
        &self,
        _request: &wefton_feature_ports::messages::SayRequest,
    ) -> Result<JsonValue, WeftonError> {
        Err(unused("AgentService::say_agent"))
    }
    fn ask_agent(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<JsonValue, WeftonError> {
        Err(unused("AgentService::ask_agent"))
    }
    fn begin_ask(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<JsonValue, WeftonError> {
        Err(unused("AgentService::begin_ask"))
    }
    fn wait_run(&self, _run_id: &str, _timeout: Duration) -> Result<JsonValue, WeftonError> {
        Err(unused("AgentService::wait_run"))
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
        Err(unused("AgentService::agent_runs"))
    }
    fn request_status(
        &self,
        _project_id: &str,
        _request_message_id: &str,
    ) -> Result<JsonValue, WeftonError> {
        Err(unused("AgentService::request_status"))
    }
    fn runner_status(&self, _project_id: &str, _actor: &str) -> Result<JsonValue, WeftonError> {
        Err(unused("AgentService::runner_status"))
    }
    fn active_worktree_count(&self, _project_id: &str) -> Result<usize, WeftonError> {
        Err(unused("AgentService::active_worktree_count"))
    }
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn number(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

fn object(pairs: &[(&str, JsonValue)]) -> JsonValue {
    JsonValue::Object(
        pairs
            .iter()
            .map(|(key, value)| (key.to_string(), value.clone()))
            .collect(),
    )
}

fn details_of(pairs: &[(&str, JsonValue)]) -> BTreeMap<String, JsonValue> {
    pairs
        .iter()
        .map(|(key, value)| (key.to_string(), value.clone()))
        .collect()
}

fn policy_empty() -> JsonValue {
    object(&[])
}

fn policy_with_sandbox() -> JsonValue {
    object(&[("sandbox", object(&[("image", text("img"))]))])
}

fn policy_with_limits() -> JsonValue {
    object(&[(
        "limits",
        object(&[("session", object(&[("turn_minutes", number(5))]))]),
    )])
}

fn project_fields(
    name: &str,
    repo: Option<&str>,
    policy: JsonValue,
    created_at: &str,
) -> BTreeMap<String, JsonValue> {
    let mut fields = BTreeMap::new();
    fields.insert("name".to_string(), text(name));
    fields.insert("repo".to_string(), repo.map_or(JsonValue::Null, text));
    fields.insert("policy".to_string(), policy);
    fields.insert("createdAt".to_string(), text(created_at));
    fields.insert("messageSeq".to_string(), number(0));
    fields
}

fn store_with(rows: &[(&str, BTreeMap<String, JsonValue>)]) -> ProjectStore {
    store_with_race(rows, false)
}

fn wrap_fake(fake: Arc<FakeState>) -> ProjectStore {
    project_store(
        fake,
        Arc::new(FakeAgents::default()),
        Arc::new(FakeClock {
            reads: AtomicUsize::new(0),
        }),
        Arc::new(FakeStatusExclusion),
        (
            Arc::new(GitPorts(Arc::new(AtomicUsize::new(0)))),
            Arc::new(GitPorts(Arc::new(AtomicUsize::new(0)))),
        ),
        (
            Arc::new(GitPorts(Arc::new(AtomicUsize::new(0)))),
            Arc::new(GitPorts(Arc::new(AtomicUsize::new(0)))),
        ),
        (
            Arc::new(GitPorts(Arc::new(AtomicUsize::new(0)))),
            stub_sync_inputs(),
        ),
    )
}

fn store_with_race(rows: &[(&str, BTreeMap<String, JsonValue>)], race: bool) -> ProjectStore {
    let fake = FakeState {
        store: FakeStore::default(),
        audit: FakeAudit,
        fs: FakeFs,
        creds: FakeCreds,
    };
    for (id, fields) in rows {
        fake.store.seed(id, fields.clone());
    }
    fake.store.patch_on_lock.store(race, Ordering::SeqCst);
    wrap_fake(Arc::new(fake))
}

fn store_pair(rows: &[(&str, BTreeMap<String, JsonValue>)]) -> (ProjectStore, Arc<FakeState>) {
    let fake = Arc::new(FakeState {
        store: FakeStore::default(),
        audit: FakeAudit,
        fs: FakeFs,
        creds: FakeCreds,
    });
    for (id, fields) in rows {
        fake.store.seed(id, fields.clone());
    }
    (wrap_fake(fake.clone()), fake)
}

fn store_with_failing_audit(rows: &[(&str, BTreeMap<String, JsonValue>)]) -> ProjectStore {
    let fake = FakeState {
        store: FakeStore::default(),
        audit: FakeFailAudit,
        fs: FakeFs,
        creds: FakeCreds,
    };
    for (id, fields) in rows {
        fake.store.seed(id, fields.clone());
    }
    project_store(
        Arc::new(fake),
        Arc::new(FakeAgents::default()),
        Arc::new(FakeClock {
            reads: AtomicUsize::new(0),
        }),
        Arc::new(FakeStatusExclusion),
        (
            Arc::new(GitPorts(Arc::new(AtomicUsize::new(0)))),
            Arc::new(GitPorts(Arc::new(AtomicUsize::new(0)))),
        ),
        (
            Arc::new(GitPorts(Arc::new(AtomicUsize::new(0)))),
            Arc::new(GitPorts(Arc::new(AtomicUsize::new(0)))),
        ),
        (
            Arc::new(GitPorts(Arc::new(AtomicUsize::new(0)))),
            stub_sync_inputs(),
        ),
    )
}

fn empty_store() -> ProjectStore {
    store_with(&[])
}

fn alpha_store() -> ProjectStore {
    store_with(&[(
        ALPHA,
        project_fields("alpha", Some("/work/alpha"), policy_empty(), ALPHA_AT),
    )])
}

fn alpha_time() -> std::time::SystemTime {
    UNIX_EPOCH + Duration::from_secs(ALPHA_SECONDS)
}

fn error_of<T>(result: Result<T, WeftonError>) -> WeftonError {
    match result {
        Ok(_) => panic!("expected the call to fail"),
        Err(error) => error,
    }
}

fn checks_request(required: Option<Vec<&str>>) -> ChecksSetRequest {
    ChecksSetRequest {
        actor: "human:tester".to_string(),
        project_id: ALPHA.to_string(),
        checks: None,
        sandbox_checks: None,
        required_checks: required.map(|names| names.iter().map(|name| name.to_string()).collect()),
    }
}

#[test]
fn project_service_open_uses_clock_and_delegates() {
    let state = Arc::new(FakeState {
        store: FakeStore::default(),
        audit: FakeAudit,
        fs: FakeFs,
        creds: FakeCreds,
    });
    let clock = Arc::new(FakeClock {
        reads: AtomicUsize::new(0),
    });
    let store = project_store(
        state.clone(),
        Arc::new(FakeAgents::default()),
        clock.clone(),
        Arc::new(FakeStatusExclusion),
        (
            Arc::new(GitPorts(Arc::new(AtomicUsize::new(0)))),
            Arc::new(GitPorts(Arc::new(AtomicUsize::new(0)))),
        ),
        (
            Arc::new(GitPorts(Arc::new(AtomicUsize::new(0)))),
            Arc::new(GitPorts(Arc::new(AtomicUsize::new(0)))),
        ),
        (
            Arc::new(GitPorts(Arc::new(AtomicUsize::new(0)))),
            stub_sync_inputs(),
        ),
    );
    assert_eq!(clock.reads.load(Ordering::SeqCst), 0);

    let error = error_of(store.open_project("", None, None, "human:tester"));
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "name must be a non-empty string");
    assert_eq!(clock.reads.load(Ordering::SeqCst), 1);

    // The open commits record + audit line as one step, landing the row.
    let project = store
        .open_project("alpha", Some("/work/alpha"), None, "human:tester")
        .unwrap();
    assert_eq!(clock.reads.load(Ordering::SeqCst), 2);
    let record = state
        .store
        .snapshot()
        .into_iter()
        .find(|row| row.id == project.id)
        .expect("open landed");
    assert_eq!(record.fields.get("name"), Some(&text("alpha")));
    assert_eq!(record.fields.get("repo"), Some(&text("/work/alpha")));
    assert_eq!(record.fields.get("policy"), Some(&policy_empty()));
    assert_eq!(record.fields.get("createdAt"), Some(&text(ALPHA_AT)));

    let error = error_of(store.open_project("alpha", Some(""), None, "human:tester"));
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "repo must be a non-empty string");
    let error = error_of(store.open_project("alpha", None, None, ""));
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "actor must be a non-empty string");
    let error = error_of(store.open_project(
        "alpha",
        None,
        Some(JsonValue::Array(Vec::new())),
        "human:tester",
    ));
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "policy must be an object");
    assert_eq!(clock.reads.load(Ordering::SeqCst), 5);
}

#[test]
fn p_get_returns_record() {
    let store = alpha_store();
    let record = get_project(&store, ALPHA).expect("alpha is stored");
    assert_eq!(record.id, ALPHA);
    assert_eq!(record.name, "alpha");
    assert_eq!(record.repo, Some("/work/alpha".to_string()));
    assert_eq!(record.policy, policy_empty());
    assert_eq!(record.created_at, alpha_time());
}

#[test]
fn p_get_unknown_not_found() {
    let store = alpha_store();
    let error = error_of(get_project(&store, "proj_missing"));
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.message, "project not found");
    assert_eq!(error.details, details_of(&[("id", text("proj_missing"))]));
}

#[test]
fn p_sandbox_show_none() {
    let store = store_with(&[(
        ALPHA,
        project_fields("alpha", None, policy_empty(), ALPHA_AT),
    )]);
    let shown = show_project_sandbox(&store, ALPHA).expect("alpha is stored");
    assert_eq!(shown.project_id, ALPHA);
    assert_eq!(shown.sandbox, None);
}

#[test]
fn p_sandbox_show_existing() {
    let store = store_with(&[(
        ALPHA,
        project_fields("alpha", None, policy_with_sandbox(), ALPHA_AT),
    )]);
    let shown = show_project_sandbox(&store, ALPHA).expect("alpha is stored");
    assert_eq!(shown.project_id, ALPHA);
    assert_eq!(shown.sandbox, Some(object(&[("image", text("img"))])));
}

#[test]
fn p_sandbox_show_unknown_not_found() {
    let error = error_of(show_project_sandbox(&alpha_store(), "proj_missing"));
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.message, "project not found");
    assert_eq!(error.details, details_of(&[("id", text("proj_missing"))]));
}

#[test]
fn p_open_model_records_no_owner() {
    let state = Arc::new(FakeState {
        store: FakeStore::default(),
        audit: FakeAudit,
        fs: FakeFs,
        creds: FakeCreds,
    });
    let clock = Arc::new(FakeClock {
        reads: AtomicUsize::new(0),
    });
    let store = project_store(
        state.clone(),
        Arc::new(FakeAgents::default()),
        clock.clone(),
        Arc::new(FakeStatusExclusion),
        (
            Arc::new(GitPorts(Arc::new(AtomicUsize::new(0)))),
            Arc::new(GitPorts(Arc::new(AtomicUsize::new(0)))),
        ),
        (
            Arc::new(GitPorts(Arc::new(AtomicUsize::new(0)))),
            Arc::new(GitPorts(Arc::new(AtomicUsize::new(0)))),
        ),
        (
            Arc::new(GitPorts(Arc::new(AtomicUsize::new(0)))),
            stub_sync_inputs(),
        ),
    );
    // The open commits record + audit line as one step, landing the row.
    let project = store
        .open_project("beta", None, None, "model:atlas")
        .unwrap();
    let record = state
        .store
        .snapshot()
        .into_iter()
        .find(|row| row.id == project.id)
        .expect("open landed");
    assert_eq!(
        record.fields.get("openedBy"),
        Some(&JsonValue::Null),
        "a bare model claim is recorded as no owner"
    );
}

#[test]
fn p_sandbox_weaken_stays_human_only() {
    let strict = object(&[(
        "sandbox",
        object(&[("image", text("img")), ("network", text("none"))]),
    )]);
    let weakened = || object(&[("image", text("img")), ("network", text("full"))]);
    let store = store_with(&[(
        ALPHA,
        project_fields("alpha", Some("/work/alpha"), strict.clone(), ALPHA_AT),
    )]);
    let done = set_project_sandbox(
        &store,
        &SandboxSetRequest {
            actor: "human:tester".to_string(),
            project_id: ALPHA.to_string(),
            sandbox: Some(weakened()),
            replace_gpu_windows: false,
            requested_by: None,
            requested_action: String::new(),
        },
    )
    .unwrap_or_else(|error| panic!("a person weakens the sandbox: {error:?}"));
    assert_eq!(done.project_id, ALPHA);
    for actor in ["model:atlas", "agent:w1"] {
        let store = store_with(&[(
            ALPHA,
            project_fields("alpha", Some("/work/alpha"), strict.clone(), ALPHA_AT),
        )]);
        let error = error_of(set_project_sandbox(
            &store,
            &SandboxSetRequest {
                actor: actor.to_string(),
                project_id: ALPHA.to_string(),
                sandbox: Some(weakened()),
                replace_gpu_windows: false,
                requested_by: None,
                requested_action: String::new(),
            },
        ));
        assert_eq!(
            error.code,
            ErrorCode::Forbidden,
            "{actor} must not weaken the sandbox"
        );
    }
}

#[test]
fn p_checks_weaken_model_refused_like_an_agent() {
    let strict = object(&[
        ("checks", object(&[("build", object(&[]))])),
        (
            "requiredChecks",
            JsonValue::Array(vec![JsonValue::String("build".into())]),
        ),
    ]);
    let store = store_with(&[(
        ALPHA,
        project_fields("alpha", Some("/work/alpha"), strict.clone(), ALPHA_AT),
    )]);
    let request = ChecksSetRequest {
        actor: "human:tester".to_string(),
        project_id: ALPHA.to_string(),
        checks: Some(object(&[])),
        sandbox_checks: None,
        required_checks: Some(Vec::new()),
    };
    set_project_checks(&store, &request)
        .unwrap_or_else(|error| panic!("a person weakens the checks: {error:?}"));
    for actor in ["model:atlas", "agent:w1"] {
        let store = store_with(&[(
            ALPHA,
            project_fields("alpha", Some("/work/alpha"), strict.clone(), ALPHA_AT),
        )]);
        let request = ChecksSetRequest {
            actor: actor.to_string(),
            project_id: ALPHA.to_string(),
            checks: Some(object(&[])),
            sandbox_checks: None,
            required_checks: Some(Vec::new()),
        };
        let error = error_of(set_project_checks(&store, &request));
        assert_eq!(
            error.code,
            ErrorCode::Forbidden,
            "{actor} weakens no checks"
        );
    }
}

#[test]
fn p_checks_none_supplied_rejected() {
    let error = error_of(set_project_checks(&alpha_store(), &checks_request(None)));
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.message,
        "give checks, sandbox_checks or requiredChecks"
    );
    assert_eq!(
        error.details,
        details_of(&[("reason", text("checks_missing"))])
    );
}

#[test]
fn p_checks_required_must_be_defined() {
    let error = error_of(set_project_checks(
        &alpha_store(),
        &checks_request(Some(vec!["build"])),
    ));
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.message,
        "policy.requiredChecks names a check that is not defined"
    );
    assert_eq!(error.details, details_of(&[("name", text("build"))]));
}

#[test]
fn p_checks_required_duplicates_rejected() {
    let error = error_of(set_project_checks(
        &alpha_store(),
        &checks_request(Some(vec!["build", "build"])),
    ));
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.message,
        "policy.requiredChecks must be an array of at most 20 distinct check names"
    );
    assert!(error.message.contains("distinct check names"));
}

fn mod_review_off() -> JsonValue {
    mod_review("off")
}

fn mod_review(mode: &str) -> JsonValue {
    object(&[
        ("id", text("test")),
        ("version", text("1")),
        ("digest", text("d")),
        (
            "review",
            object(&[("mode", text(mode)), ("maxReworkRounds", number(3))]),
        ),
    ])
}

#[test]
fn review_mode_audit_before_includes_inherited_mod() {
    for mode in ["off", "t3-only"] {
        let policy = object(&[("mod", mod_review(mode))]);
        let store = store_with(&[(ALPHA, project_fields("alpha", None, policy, ALPHA_AT))]);
        wefton_projects::project_store::set_review_mode(
            &store,
            &format!("human:review-before-{mode}"),
            ALPHA,
            "standard",
        )
        .unwrap();
    }
}

#[test]
fn human_initial_review_mode_must_be_valid() {
    for policy in [
        object(&[("review", object(&[("mode", text("sometimes"))]))]),
        object(&[(
            "limits",
            object(&[("review", object(&[("mode", JsonValue::Null)]))]),
        )]),
        object(&[("mod", mod_review("sometimes"))]),
    ] {
        let store = alpha_store();
        let error = wefton_projects::project_store::open_project(
            &store,
            &wefton_projects::project_store::OpenProjectRequest {
                checks_source: None,
                name: "rollback-fixture".into(),
                repo: None,
                policy: Some(policy),
                actor: "human:invalid-review".into(),
                now: UNIX_EPOCH,
                main_ref: None,
                verified_git_folder: None,
            },
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(
            error.details.get("reason"),
            Some(&text("review_mode_invalid"))
        );
    }
}

#[test]
fn human_initial_review_mode_is_recorded_in_open_audit() {
    for policy in [
        object(&[("review", object(&[("mode", text("off"))]))]),
        object(&[(
            "limits",
            object(&[("review", object(&[("mode", text("off"))]))]),
        )]),
        object(&[("mod", mod_review_off())]),
    ] {
        let store = alpha_store();
        let result = wefton_projects::project_store::open_project(
            &store,
            &wefton_projects::project_store::OpenProjectRequest {
                checks_source: None,
                name: "rollback-fixture".into(),
                repo: None,
                policy: Some(policy),
                actor: "human:review-open-test".into(),
                now: UNIX_EPOCH,
                main_ref: None,
                verified_git_folder: None,
            },
        );
        assert!(result.is_ok(), "{result:?}");
    }
}

#[test]
fn nonhuman_cannot_open_project_with_review_mode() {
    for policy in [
        object(&[("review", object(&[("mode", text("off"))]))]),
        object(&[(
            "limits",
            object(&[("review", object(&[("mode", text("off"))]))]),
        )]),
        object(&[("mod", mod_review_off())]),
    ] {
        let store = alpha_store();
        let result = wefton_projects::project_store::open_project(
            &store,
            &wefton_projects::project_store::OpenProjectRequest {
                checks_source: None,
                name: "rollback-fixture".into(),
                repo: None,
                policy: Some(policy),
                actor: "agent:agent_11111111111111111111111111111111".into(),
                now: UNIX_EPOCH,
                main_ref: None,
                verified_git_folder: None,
            },
        );
        assert_eq!(result.unwrap_err().code, ErrorCode::Forbidden);
    }
}

#[test]
fn human_mod_review_change_is_recorded_atomically() {
    let store = alpha_store();
    let mod_off = mod_review_off();
    let result = wefton_projects::project_store::set_project_mod(
        &store,
        "human:review-mod-test",
        ALPHA,
        &mod_off,
    )
    .unwrap();
    let JsonValue::Object(policy) = result.policy else {
        panic!("policy")
    };
    assert_eq!(policy.get("mod"), Some(&mod_off));
}

#[test]
fn nonleader_cannot_switch_review_off_by_selecting_mod() {
    let store = alpha_store();
    let before = get_project(&store, ALPHA).unwrap();
    let mod_off = mod_review_off();
    let result = wefton_projects::project_store::set_project_mod(
        &store,
        "agent:agent_11111111111111111111111111111111",
        ALPHA,
        &mod_off,
    );
    assert_eq!(result.unwrap_err().code, ErrorCode::Forbidden);
    assert_eq!(get_project(&store, ALPHA).unwrap(), before);
}

#[test]
fn null_project_mode_cannot_bypass_mod_authorization() {
    let policy = object(&[("review", object(&[("mode", JsonValue::Null)]))]);
    let store = store_with(&[(ALPHA, project_fields("alpha", None, policy, ALPHA_AT))]);
    let before = get_project(&store, ALPHA).unwrap();
    let result = wefton_projects::project_store::set_project_mod(
        &store,
        "agent:agent_11111111111111111111111111111111",
        ALPHA,
        &mod_review_off(),
    );
    assert_eq!(result.unwrap_err().code, ErrorCode::Forbidden);
    assert_eq!(get_project(&store, ALPHA).unwrap(), before);
}

#[test]
fn review_mode_change_commits_with_its_audit_line() {
    // One step, not two: the mode lands and its audit line rides the same
    // commit. The old two-step shape failed here because the fixture audit
    // rejects the trailing emit.
    let (store, fake) = store_pair(&[(
        ALPHA,
        project_fields("alpha", Some("/work/alpha"), policy_empty(), ALPHA_AT),
    )]);
    wefton_projects::project_store::set_review_mode(&store, "human:test", ALPHA, "off").unwrap();
    let record = get_project(&store, ALPHA).unwrap();
    let JsonValue::Object(policy) = &record.policy else {
        panic!("policy");
    };
    let Some(JsonValue::Object(review)) = policy.get("review") else {
        panic!("review");
    };
    assert_eq!(review.get("mode"), Some(&text("off")));
    assert_eq!(
        fake.store.audited.lock().expect("fixture lock").as_slice(),
        ["policy.review_mode_set"]
    );
}

#[test]
fn legacy_review_mode_moves_to_policy_on_limits_read() {
    let old = object(&[(
        "review",
        object(&[("mode", text("off")), ("max_rework_rounds", number(5))]),
    )]);
    let store = store_with(&[(
        ALPHA,
        project_fields("alpha", None, object(&[("limits", old)]), ALPHA_AT),
    )]);
    let limits = project_limits(&store, ALPHA).unwrap();
    assert_eq!(
        limits,
        object(&[("review", object(&[("max_rework_rounds", number(5))]))])
    );
    let record = get_project(&store, ALPHA).unwrap();
    let JsonValue::Object(policy) = &record.policy else {
        panic!("policy")
    };
    assert_eq!(policy["review"], object(&[("mode", text("off"))]));
    project_limits(&store, ALPHA).unwrap();
    assert_eq!(get_project(&store, ALPHA).unwrap(), record);
}

#[test]
fn limits_set_on_legacy_review_mode_succeeds_and_migrates() {
    let old = object(&[(
        "review",
        object(&[("mode", text("off")), ("max_rework_rounds", number(5))]),
    )]);
    let store = store_with(&[(
        ALPHA,
        project_fields("alpha", None, object(&[("limits", old)]), ALPHA_AT),
    )]);
    let patch = object(&[("session", object(&[("stall_minutes", number(5))]))]);
    let record =
        set_project_limits(&store, "human:rollback-test", ALPHA, &patch, true, None).unwrap();
    let JsonValue::Object(policy) = &record.policy else {
        panic!("policy");
    };
    assert_eq!(policy["review"], object(&[("mode", text("off"))]));
    assert_eq!(
        project_limits(&store, ALPHA).unwrap(),
        object(&[
            ("review", object(&[("max_rework_rounds", number(5))])),
            ("session", object(&[("stall_minutes", number(5))])),
        ])
    );
}

#[test]
fn mod_select_on_legacy_review_mode_passes_the_locked_load() {
    let old = object(&[("review", object(&[("mode", text("off"))]))]);
    let (store, fake) = store_pair(&[(
        ALPHA,
        project_fields("alpha", None, object(&[("limits", old)]), ALPHA_AT),
    )]);
    // The migration and the mod change each commit with their own audit
    // line: no trailing emit stands between them, and the locked load never
    // trips `lock_reentrant`.
    let record = wefton_projects::project_store::set_project_mod(
        &store,
        "human:tester",
        ALPHA,
        &mod_review_off(),
    )
    .unwrap();
    let JsonValue::Object(policy) = &record.policy else {
        panic!("policy");
    };
    assert_eq!(policy["review"], object(&[("mode", text("off"))]));
    assert_eq!(policy.get("mod"), Some(&mod_review_off()));
    assert_eq!(
        fake.store.audited.lock().expect("fixture lock").as_slice(),
        ["policy.review_mode_migrated", "policy.mod_set"]
    );
}

#[test]
fn p_limits_get_stored() {
    let store = store_with(&[(
        ALPHA,
        project_fields("alpha", None, policy_with_limits(), ALPHA_AT),
    )]);
    let limits = project_limits(&store, ALPHA).expect("alpha is stored");
    assert_eq!(
        limits,
        object(&[("session", object(&[("turn_minutes", number(5))]))])
    );
}

#[test]
fn p_limits_get_none_is_empty_object() {
    let limits = project_limits(&alpha_store(), ALPHA).expect("alpha is stored");
    assert_eq!(limits, object(&[]));
}

#[test]
fn service_effective_limits_reads_and_validates_stored_policy() {
    let budget = object(&[("default", object(&[("max_turns", number(5))]))]);
    let limits = object(&[("budget", budget)]);
    let store = store_with(&[(
        ALPHA,
        project_fields(
            "alpha",
            None,
            object(&[("limits", limits.clone())]),
            ALPHA_AT,
        ),
    )]);
    let effective = store.effective_project_limits(ALPHA).unwrap();
    let JsonValue::Object(effective) = effective else {
        panic!("effective limits are an object")
    };
    assert_eq!(effective.get("budget"), limits_map(&limits).get("budget"));
    assert!(matches!(
        effective.get("retention"),
        Some(JsonValue::Object(_))
    ));
    let JsonValue::Object(bare) = alpha_store().effective_project_limits(ALPHA).unwrap() else {
        panic!("effective limits are an object")
    };
    // Bare effective limits now also hold cpu and entries beside memory,
    // disk and retention.
    assert_eq!(bare.len(), 5);
    assert!(bare.contains_key("retention"));
    assert!(bare.contains_key("memory"));
    assert!(bare.contains_key("disk"));
    assert!(bare.contains_key("cpu"));
    assert!(bare.contains_key("entries"));
    assert_eq!(
        bare.get("disk"),
        Some(&object(
            &[("worker", text("8g")), ("reviewer", text("8g")),]
        ))
    );
    assert_eq!(
        store.effective_project_limits(BETA).unwrap_err().code,
        ErrorCode::NotFound
    );
    let invalid = store_with(&[(
        ALPHA,
        project_fields(
            "alpha",
            None,
            object(&[("limits", object(&[("budget", JsonValue::Bool(true))]))]),
            ALPHA_AT,
        ),
    )]);
    assert!(invalid.effective_project_limits(ALPHA).is_err());
}

#[test]
fn p_limits_set_unknown_project() {
    let limits = object(&[("session", object(&[]))]);
    let error = error_of(set_project_limits(
        &alpha_store(),
        "human:tester",
        "proj_missing",
        &limits,
        false,
        None,
    ));
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.message, "project not found");
    assert_eq!(error.details, details_of(&[("id", text("proj_missing"))]));
}

#[test]
fn edge_set_limits_review_mode_is_refused() {
    // `review.mode` is a migration-only key: a direct write refuses it.
    let limits = object(&[("review", object(&[("mode", text("strict"))]))]);
    let error = error_of(set_project_limits(
        &alpha_store(),
        "human:tester",
        ALPHA,
        &limits,
        false,
        None,
    ));
    assert_eq!(error.code, ErrorCode::InvalidInput);
}

#[test]
fn p_service_projects_lists_all() {
    let store = store_with(&[
        (
            ALPHA,
            project_fields("alpha", None, policy_empty(), ALPHA_AT),
        ),
        (BETA, project_fields("beta", None, policy_empty(), BETA_AT)),
    ]);
    let projects = store.projects().expect("two projects are stored");
    assert_eq!(projects.len(), 2);
    let ids: BTreeSet<String> = projects.into_iter().map(|project| project.id).collect();
    assert_eq!(ids, BTreeSet::from([ALPHA.to_string(), BETA.to_string()]));
}

#[test]
fn edge_project_store_binds_ports() {
    let projects = empty_store().projects().expect("an empty store lists");
    assert_eq!(projects.len(), 0);
}

#[test]
fn edge_worktrees_known_project() {
    let worktrees = alpha_store().worktrees(ALPHA).expect("alpha is stored");
    assert_eq!(worktrees.len(), 0);
}

#[test]
fn edge_worktrees_empty_id() {
    let error = error_of(alpha_store().worktrees(""));
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.message, "project not found");
    assert_eq!(error.details, details_of(&[("id", text(""))]));
}

#[test]
fn edge_worktrees_blank_id() {
    let error = error_of(alpha_store().worktrees("   "));
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.details, details_of(&[("id", text("   "))]));
}

#[test]
fn edge_worktrees_unknown_id() {
    let error = error_of(alpha_store().worktrees("proj_missing"));
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.details, details_of(&[("id", text("proj_missing"))]));
}

#[test]
fn edge_worktrees_non_ascii_id() {
    let error = error_of(alpha_store().worktrees("proj_\u{e9}"));
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.details, details_of(&[("id", text("proj_\u{e9}"))]));
}

#[test]
fn edge_worktrees_empty_store() {
    let error = error_of(empty_store().worktrees(ALPHA));
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.details, details_of(&[("id", text(ALPHA))]));
}

#[test]
fn edge_select_known_project() {
    let selected = alpha_store().select_environment(ALPHA);
    assert!(matches!(selected, Ok(EnvironmentSelection)));
}

#[test]
fn edge_select_empty_id() {
    let error = error_of(alpha_store().select_environment(""));
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.details, details_of(&[("id", text(""))]));
}

#[test]
fn edge_select_blank_id() {
    let error = error_of(alpha_store().select_environment("   "));
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.details, details_of(&[("id", text("   "))]));
}

#[test]
fn edge_select_unknown_id() {
    let error = error_of(alpha_store().select_environment("proj_missing"));
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.details, details_of(&[("id", text("proj_missing"))]));
}

#[test]
fn edge_select_non_ascii_id() {
    let error = error_of(alpha_store().select_environment("proj_\u{e9}"));
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.details, details_of(&[("id", text("proj_\u{e9}"))]));
}

#[test]
fn edge_select_empty_store() {
    let error = error_of(empty_store().select_environment(ALPHA));
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.details, details_of(&[("id", text(ALPHA))]));
}

#[test]
fn edge_get_project_empty_id() {
    let error = error_of(get_project(&alpha_store(), ""));
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.message, "project not found");
    assert_eq!(error.details, details_of(&[("id", text(""))]));
}

#[test]
fn edge_get_project_blank_id() {
    let error = error_of(get_project(&alpha_store(), "   "));
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.details, details_of(&[("id", text("   "))]));
}

#[test]
fn edge_get_project_non_ascii_id() {
    let error = error_of(get_project(&alpha_store(), "proj_\u{e9}"));
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.details, details_of(&[("id", text("proj_\u{e9}"))]));
}

#[test]
fn edge_get_project_empty_store() {
    let error = error_of(get_project(&empty_store(), ALPHA));
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.details, details_of(&[("id", text(ALPHA))]));
}

#[test]
fn edge_get_project_store_lookup() {
    let store = store_with(&[
        (BETA, project_fields("beta", None, policy_empty(), BETA_AT)),
        (
            ALPHA,
            project_fields("alpha", None, policy_empty(), ALPHA_AT),
        ),
    ]);
    let record = get_project(&store, ALPHA).expect("alpha is stored");
    assert_eq!(record.name, "alpha");
    assert_eq!(record.created_at, alpha_time());
}

#[test]
fn edge_sandbox_show_empty_id() {
    let error = error_of(show_project_sandbox(&alpha_store(), ""));
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.details, details_of(&[("id", text(""))]));
}

#[test]
fn edge_sandbox_show_blank_id() {
    let error = error_of(show_project_sandbox(&alpha_store(), "   "));
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.details, details_of(&[("id", text("   "))]));
}

#[test]
fn edge_sandbox_show_non_ascii_id() {
    let error = error_of(show_project_sandbox(&alpha_store(), "proj_\u{e9}"));
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.details, details_of(&[("id", text("proj_\u{e9}"))]));
}

#[test]
fn edge_sandbox_show_empty_store() {
    let error = error_of(show_project_sandbox(&empty_store(), ALPHA));
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.details, details_of(&[("id", text(ALPHA))]));
}

#[test]
fn edge_limits_empty_id() {
    let error = error_of(project_limits(&alpha_store(), ""));
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "projectId must be a non-empty string");
    assert_eq!(error.details, details_of(&[]));
}

#[test]
fn edge_limits_blank_id() {
    let error = error_of(project_limits(&alpha_store(), "   "));
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "projectId must be a non-empty string");
}

#[test]
fn edge_limits_unknown_id() {
    let error = error_of(project_limits(&alpha_store(), "proj_missing"));
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.details, details_of(&[("id", text("proj_missing"))]));
}

#[test]
fn edge_limits_non_ascii_id() {
    let error = error_of(project_limits(&alpha_store(), "proj_\u{e9}"));
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.details, details_of(&[("id", text("proj_\u{e9}"))]));
}

#[test]
fn edge_limits_empty_store() {
    let error = error_of(project_limits(&empty_store(), ALPHA));
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.details, details_of(&[("id", text(ALPHA))]));
}

#[test]
fn limits_patch_reads_after_authority_lock_is_acquired() {
    let store = store_with_race(
        &[(
            ALPHA,
            project_fields("alpha", None, policy_empty(), ALPHA_AT),
        )],
        true,
    );
    let patch = object(&[("session", object(&[("stall_minutes", number(3))]))]);
    set_project_limits(&store, "human:rollback-test", ALPHA, &patch, true, None).unwrap();
    assert_eq!(
        project_limits(&store, ALPHA).unwrap(),
        object(&[(
            "session",
            object(&[("stall_minutes", number(5)), ("stall_minutes", number(3))])
        )])
    );
}

#[test]
fn diskfull_extra_spend_checks_the_locked_version_and_full_replacements() {
    use wefton_projects::project_store::{OpenProjectRequest, open_project};

    let state = Arc::new(fixture_state());
    state.store.seed(
        ALPHA,
        project_fields("alpha", None, policy_empty(), ALPHA_AT),
    );
    let leader = "agent_0123456789abcdef0123456789abcde1";
    let actor = format!("agent:{leader}");
    let agents = FakeAgents {
        leader: Some(leader.into()),
        copy_worker: Mutex::new(Some(object(&[
            ("role", text("leader")),
            ("projectId", text(ALPHA)),
        ]))),
        ..Default::default()
    };
    let ports = Arc::new(GitPorts(Arc::new(AtomicUsize::new(0))));
    let store = project_store(
        state.clone(),
        Arc::new(agents),
        Arc::new(FakeClock {
            reads: AtomicUsize::new(0),
        }),
        Arc::new(FakeStatusExclusion),
        (ports.clone(), ports.clone()),
        (ports.clone(), ports.clone()),
        (ports, stub_sync_inputs()),
    );
    let denied = |error: WeftonError| {
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert_eq!(
            error.details["reason"],
            text("usage_extra_spend_human_required")
        );
    };
    let paid = object(&[("usage", object(&[("extra_spend_cents", number(250))]))]);
    let request = OpenProjectRequest {
        checks_source: None,
        name: "import".into(),
        repo: None,
        policy: Some(object(&[("limits", paid.clone())])),
        actor: actor.clone(),
        now: alpha_time(),
        main_ref: None,
        verified_git_folder: None,
    };
    denied(error_of(open_project(&store, &request)));
    assert_eq!(state.store.snapshot().len(), 1);
    set_project_limits(
        &store,
        "human:test",
        ALPHA,
        &paid,
        false,
        Some(&wefton_cli::person::admit_person(Some("human:test"), false).unwrap()),
    )
    .unwrap();
    denied(error_of(set_project_limits(
        &store,
        &actor,
        ALPHA,
        &object(&[]),
        false,
        None,
    )));
    let reset = object(&[("usage", JsonValue::Null)]);
    denied(error_of(set_project_limits(
        &store, &actor, ALPHA, &reset, true, None,
    )));
    assert_eq!(project_limits(&store, ALPHA).unwrap(), paid);

    // Before the lock this patch looks unchanged. Another writer removes
    // the ceiling on lock acquisition, so restoring it now requires a person.
    state.store.patch_on_lock.store(true, Ordering::SeqCst);
    denied(error_of(set_project_limits(
        &store, &actor, ALPHA, &paid, true, None,
    )));
    assert_eq!(state.store.snapshot()[0].version, 3);
    assert_eq!(
        project_limits(&store, ALPHA).unwrap(),
        object(&[("session", object(&[("stall_minutes", number(5))]))])
    );
    assert_eq!(*state.store.audited.lock().unwrap(), ["policy.limits_set"]);
}

#[test]
fn limits_patch_preserves_sibling_settings() {
    let store = alpha_store();
    let first = object(&[("session", object(&[("stall_minutes", number(5))]))]);
    let second = object(&[("session", object(&[("stall_minutes", number(3))]))]);
    set_project_limits(&store, "human:rollback-test", ALPHA, &first, true, None).unwrap();
    set_project_limits(&store, "human:rollback-test", ALPHA, &second, true, None).unwrap();
    assert_eq!(
        project_limits(&store, ALPHA).unwrap(),
        object(&[(
            "session",
            object(&[("stall_minutes", number(5)), ("stall_minutes", number(3))])
        )])
    );
}

#[test]
fn limits_patch_nested_null_removes_the_key() {
    let store = alpha_store();
    let first = object(&[("session", object(&[("stall_minutes", number(5))]))]);
    set_project_limits(&store, "human:rollback-test", ALPHA, &first, true, None).unwrap();
    assert_eq!(
        project_limits(&store, ALPHA).unwrap(),
        object(&[("session", object(&[("stall_minutes", number(5))]))])
    );
    // A nested patch `null` drops the stored override instead of
    // storing a null or silently keeping the value.
    let remove = object(&[("session", object(&[("stall_minutes", JsonValue::Null)]))]);
    set_project_limits(&store, "human:rollback-test", ALPHA, &remove, true, None).unwrap();
    assert_eq!(
        project_limits(&store, ALPHA).unwrap(),
        object(&[("session", object(&[]))])
    );
    // A full replacement keeps nulls as given.
    set_project_limits(&store, "human:rollback-test", ALPHA, &remove, false, None).unwrap();
    assert_eq!(project_limits(&store, ALPHA).unwrap(), remove);
}

#[test]
fn edge_set_limits_empty_actor() {
    let limits = object(&[("session", object(&[]))]);
    let error = error_of(set_project_limits(
        &alpha_store(),
        "",
        ALPHA,
        &limits,
        false,
        None,
    ));
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "actor must be a non-empty string");
    assert_eq!(error.details, details_of(&[]));
}

#[test]
fn edge_set_limits_blank_actor() {
    let limits = object(&[("session", object(&[]))]);
    let error = error_of(set_project_limits(
        &alpha_store(),
        "   ",
        ALPHA,
        &limits,
        false,
        None,
    ));
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "actor must be a non-empty string");
    assert_eq!(error.details, details_of(&[]));
}

#[test]
fn edge_set_limits_empty_id() {
    let limits = object(&[("session", object(&[]))]);
    let store = alpha_store();
    let error = error_of(set_project_limits(
        &store,
        "human:tester",
        "",
        &limits,
        false,
        None,
    ));
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.details, details_of(&[("id", text(""))]));
}

#[test]
fn edge_set_limits_blank_id() {
    let limits = object(&[("session", object(&[]))]);
    let store = alpha_store();
    let error = error_of(set_project_limits(
        &store,
        "human:tester",
        "   ",
        &limits,
        false,
        None,
    ));
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.details, details_of(&[("id", text("   "))]));
}

#[test]
fn edge_set_limits_non_ascii_id() {
    let limits = object(&[("session", object(&[]))]);
    let store = alpha_store();
    let error = error_of(set_project_limits(
        &store,
        "human:tester",
        "proj_\u{e9}",
        &limits,
        false,
        None,
    ));
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.details, details_of(&[("id", text("proj_\u{e9}"))]));
}

#[test]
fn edge_set_limits_empty_store() {
    let limits = object(&[("session", object(&[]))]);
    let store = empty_store();
    let error = error_of(set_project_limits(
        &store,
        "human:tester",
        ALPHA,
        &limits,
        false,
        None,
    ));
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.details, details_of(&[("id", text(ALPHA))]));
}

#[test]
fn edge_checks_required_empty_name() {
    let error = error_of(set_project_checks(
        &alpha_store(),
        &checks_request(Some(vec![""])),
    ));
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.message,
        "policy.requiredChecks must be an array of at most 20 distinct check names"
    );
    assert_eq!(error.details, details_of(&[]));
}

#[test]
fn edge_checks_required_blank_name() {
    let error = error_of(set_project_checks(
        &alpha_store(),
        &checks_request(Some(vec!["  "])),
    ));
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.message,
        "policy.requiredChecks must be an array of at most 20 distinct check names"
    );
    assert_eq!(error.details, details_of(&[]));
}

#[test]
fn edge_checks_required_non_ascii_name() {
    let request = checks_request(Some(vec!["b\u{fc}ild"]));
    let error = error_of(set_project_checks(&alpha_store(), &request));
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.message,
        "policy.requiredChecks names a check that is not defined"
    );
    assert_eq!(error.details, details_of(&[("name", text("b\u{fc}ild"))]));
}

#[test]
fn edge_checks_empty_store() {
    let request = checks_request(Some(vec!["build"]));
    let error = error_of(set_project_checks(&empty_store(), &request));
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.details, details_of(&[("id", text(ALPHA))]));
}

struct FakeStatusExclusion;

impl wefton_execution_ports::process::StatusExclusionPort for FakeStatusExclusion {
    fn exclude_from_status(
        &self,
        _repo: &std::path::Path,
        _entry: &str,
        _git: &wefton_foundation::git_repo::GitRepo,
    ) -> wefton_execution_ports::process::StatusExcludeOutcome {
        wefton_execution_ports::process::StatusExcludeOutcome::Applied
    }
}

#[allow(dead_code)]
pub(crate) fn git_stub_store(calls: Arc<AtomicUsize>) -> ProjectStore {
    let ports = Arc::new(GitPorts(calls));
    project_store(
        Arc::new(FakeState {
            store: FakeStore::default(),
            audit: FakeAudit,
            fs: FakeFs,
            creds: FakeCreds,
        }),
        Arc::new(FakeAgents::default()),
        Arc::new(FakeClock {
            reads: AtomicUsize::new(0),
        }),
        Arc::new(FakeStatusExclusion),
        (ports.clone(), ports.clone()),
        (ports.clone(), ports.clone()),
        (
            ports.clone(),
            (
                Arc::new(StubSyncProbe),
                Default::default(),
                "linux".to_owned(),
                ports,
            ),
        ),
    )
}

#[allow(dead_code)]
pub(crate) fn fixture_state() -> FakeState {
    FakeState {
        store: FakeStore::default(),
        audit: FakeAudit,
        fs: FakeFs,
        creds: FakeCreds,
    }
}
#[allow(dead_code)]
pub(crate) fn fixture_agents() -> FakeAgents {
    FakeAgents::default()
}

#[test]
fn service_get_project_reads_existing_and_refuses_missing() {
    let store = alpha_store();
    let record = ProjectService::get_project(&store, ALPHA).expect("stored project");
    assert_eq!(record.id, ALPHA);
    assert_eq!(record.name, "alpha");
    let error = ProjectService::get_project(&store, "proj_missing").unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.details, details_of(&[("id", text("proj_missing"))]));
}

#[test]
fn project_policy_write_rejects_authority_lock_after_project_lock() {
    let store = alpha_store();
    let project_guard = wefton_state_ports::store::authority_reentry::enter_project();
    let mut request = checks_request(None);
    request.checks = Some(object(&[("build", text("cargo build"))]));
    let error = error_of(set_project_checks(&store, &request));
    assert_eq!(
        error.details.get("reason"),
        Some(&text("lock_order_violation"))
    );
    drop(project_guard);
}

#[test]
fn project_policy_writer_takes_authority_lock_before_its_store_update() {
    // The change and its audit line commit as one step: a failing audit no
    // longer fails the write, the obligation rides with the record and the
    // update still lands inside the authority lock.
    let store = store_with_failing_audit(&[(
        ALPHA,
        project_fields("alpha", Some("/work/alpha"), policy_empty(), ALPHA_AT),
    )]);
    let mut request = checks_request(None);
    request.checks = Some(object(&[("build", text("cargo build"))]));
    set_project_checks(&store, &request).unwrap();
    let project = get_project(&store, ALPHA).unwrap();
    assert_ne!(project.policy, policy_empty());
}

#[test]
fn unavailable_audited_commit_leaves_checks_and_limits_unchanged() {
    let store = store_with_failing_audit(&[(
        ALPHA,
        project_fields("alpha", Some("/work/alpha"), policy_empty(), ALPHA_AT),
    )]);
    let mut request = checks_request(None);
    // The fake refuses the audited transaction for this actor.
    request.actor = "human:audit-unavailable".into();
    request.checks = Some(object(&[("build", text("cargo build"))]));
    let error = error_of(set_project_checks(&store, &request));
    assert_eq!(error.code, ErrorCode::Unsupported);
    let project = get_project(&store, ALPHA).unwrap();
    assert_eq!(project.policy, policy_empty(), "no unaudited checks");
    let limits = object(&[("review", object(&[("diversity", text("off"))]))]);
    let error = error_of(set_project_limits(
        &store,
        &request.actor,
        ALPHA,
        &limits,
        true,
        None,
    ));
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(
        get_project(&store, ALPHA).unwrap().policy,
        policy_empty(),
        "no unaudited diversity change"
    );
}

fn limits_map(limits: &JsonValue) -> BTreeMap<String, JsonValue> {
    match limits {
        JsonValue::Object(map) => map.clone(),
        _ => panic!("limits are an object"),
    }
}

fn retention_of(store: &ProjectStore) -> Result<BTreeMap<String, JsonValue>, WeftonError> {
    match store.effective_project_limits(ALPHA)? {
        JsonValue::Object(mut map) => match map.remove("retention") {
            Some(JsonValue::Object(retention)) => Ok(retention),
            other => panic!("retention is an object, got {other:?}"),
        },
        _ => panic!("effective limits are an object"),
    }
}

fn retention_store(retention: JsonValue) -> ProjectStore {
    store_with(&[(
        ALPHA,
        project_fields(
            "alpha",
            None,
            object(&[("limits", object(&[("retention", retention)]))]),
            ALPHA_AT,
        ),
    )])
}

#[test]
fn r17_effective_limits_supply_retention_defaults_without_overrides() {
    let retention = retention_of(&alpha_store()).unwrap();
    let signed = |value| JsonValue::Number(JsonNumber::Signed(value));
    assert_eq!(retention.get("run_log_days"), Some(&signed(14)));
    assert_eq!(retention.get("temp_days"), Some(&signed(7)));
}

#[test]
fn r17_effective_limits_merge_retention_overrides_over_defaults() {
    let retention = retention_of(&retention_store(object(&[("run_log_days", number(3))]))).unwrap();
    assert_eq!(retention.get("run_log_days"), Some(&number(3)));
    assert_eq!(
        retention.get("temp_days"),
        Some(&JsonValue::Number(JsonNumber::Signed(7)))
    );
}

#[test]
fn r17_effective_limits_refuse_invalid_retention_with_the_real_validator_reason() {
    let error = retention_of(&retention_store(object(&[("run_log_days", number(0))]))).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("retention_invalid".into()))
    );
}

#[test]
fn r17_prune_entry_translates_the_real_validator_rejection() {
    use wefton_maintenance::ops_retention_data::{ProjectPruneRequest, prune_project_data};
    for retention in [
        object(&[("run_log_days", number(0))]),
        object(&[("temp_days", number(3651))]),
    ] {
        let projects = retention_store(retention);
        let state = FakeState {
            store: FakeStore::default(),
            audit: FakeAudit,
            fs: FakeFs,
            creds: FakeCreds,
        };
        let request = ProjectPruneRequest {
            data_dir: std::path::PathBuf::from("data"),
            project_id: ALPHA.into(),
            actor: "human:owner".into(),
            now: UNIX_EPOCH + Duration::from_secs(30 * 86_400),
        };
        let error =
            prune_project_data(&state, &FakeAgents::default(), &projects, &request).unwrap_err();
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("retention_policy_invalid".into()))
        );
    }
}

#[test]
fn rollback_removes_only_the_unchanged_project() {
    let store = empty_store();
    let request = wefton_projects::project_store::OpenProjectRequest {
        checks_source: None,
        name: "rollback-fixture".into(),
        repo: None,
        policy: None,
        actor: "human:rollback-test".into(),
        now: alpha_time(),
        main_ref: None,
        verified_git_folder: None,
    };
    let (project, proof) =
        wefton_projects::project_store::open_project_with_rollback(&store, &request).unwrap();
    wefton_projects::project_store::rollback_open_project(&store, proof).unwrap();
    assert!(get_project(&store, &project.id).is_err());
}

#[cfg(target_os = "linux")]
#[allow(dead_code)]
#[path = "worker_git_copy/real_repo.rs"]
pub(crate) mod real_worker_git_copy;

#[test]
fn limits_patch_null_for_an_unset_section_is_a_no_op() {
    let store = alpha_store();
    let remove = object(&[("retention", object(&[("disk_warn_gb", JsonValue::Null)]))]);
    set_project_limits(&store, "human:rollback-test", ALPHA, &remove, true, None).unwrap();
    assert_eq!(
        project_limits(&store, ALPHA).unwrap(),
        object(&[("retention", object(&[]))])
    );
}

/// The gate stands at the write: a nested patch that sets the
/// person-only ceiling is refused without the typed proof — whatever
/// the actor string claims — and the record is unchanged. The same
/// patch with the proof lands.
#[test]
fn person_only_ceiling_set_needs_typed_proof_at_the_write() {
    let store = alpha_store();
    let nested = object(&[("usage", object(&[("extra_spend_cents", number(99999))]))]);
    let before = project_limits(&store, ALPHA).unwrap();
    let error = error_of(set_project_limits(
        &store,
        "human:made-up",
        ALPHA,
        &nested,
        true,
        None,
    ));
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(
        error.details.get("reason"),
        Some(&text("usage_extra_spend_human_required"))
    );
    assert_eq!(
        project_limits(&store, ALPHA).unwrap(),
        before,
        "the refused write stores nothing"
    );
    let person = wefton_cli::person::admit_person(Some("human:rollback-test"), false)
        .expect("a person on a test host");
    set_project_limits(
        &store,
        "human:rollback-test",
        ALPHA,
        &nested,
        true,
        Some(&person),
    )
    .unwrap();
    assert_ne!(project_limits(&store, ALPHA).unwrap(), before);
}

/// Clearing the person-only ceiling — by dotted null or by clearing
/// the whole section — needs the typed proof too.
#[test]
fn person_only_ceiling_clear_needs_typed_proof_at_the_write() {
    let store = alpha_store();
    let person = wefton_cli::person::admit_person(Some("human:rollback-test"), false)
        .expect("a person on a test host");
    let nested = object(&[("usage", object(&[("extra_spend_cents", number(250))]))]);
    set_project_limits(
        &store,
        "human:rollback-test",
        ALPHA,
        &nested,
        true,
        Some(&person),
    )
    .unwrap();
    for clear in [
        object(&[("usage", object(&[("extra_spend_cents", JsonValue::Null)]))]),
        object(&[("usage", JsonValue::Null)]),
    ] {
        let before = project_limits(&store, ALPHA).unwrap();
        let error = error_of(set_project_limits(
            &store,
            "human:made-up",
            ALPHA,
            &clear,
            true,
            None,
        ));
        assert_eq!(
            error.details.get("reason"),
            Some(&text("usage_extra_spend_human_required"))
        );
        assert_eq!(
            project_limits(&store, ALPHA).unwrap(),
            before,
            "the refused clear stores nothing"
        );
    }
    let clear = object(&[("usage", object(&[("extra_spend_cents", JsonValue::Null)]))]);
    set_project_limits(
        &store,
        "human:rollback-test",
        ALPHA,
        &clear,
        true,
        Some(&person),
    )
    .unwrap();
}

/// A spend ceiling never enters through the initial policy, by any
/// spelling: open first, then the person sets it at the write.
#[test]
fn open_project_refuses_a_smuggled_ceiling() {
    let store = alpha_store();
    let policy = object(&[(
        "limits",
        object(&[("usage", object(&[("extra_spend_cents", number(99999))]))]),
    )]);
    let error = error_of(wefton_projects::project_store::open_project(
        &store,
        &wefton_projects::project_store::OpenProjectRequest {
            checks_source: None,
            name: "rollback-fixture".into(),
            repo: None,
            policy: Some(policy),
            actor: "human:made-up".into(),
            now: UNIX_EPOCH,
            main_ref: None,
            verified_git_folder: None,
        },
    ));
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(
        error.details.get("reason"),
        Some(&text("usage_extra_spend_human_required"))
    );
}

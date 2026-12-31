use wefton_contracts::proto_vocab::ContextPolicy;
use wefton_foundation::core_error::ErrorCode;
use wefton_messages::msg_send::{
    idempotency_window_ms, may_steer, parse_context_policy, sender_may_send_as,
};

#[test]
fn t10_seven_day_window() {
    assert_eq!(idempotency_window_ms(), 604_800_000);
}

#[test]
fn t10_context_continue() {
    assert_eq!(
        parse_context_policy("continue").unwrap(),
        ContextPolicy::Continue
    );
}

#[test]
fn t10_context_compact() {
    assert_eq!(
        parse_context_policy("compact").unwrap(),
        ContextPolicy::Compact
    );
}

#[test]
fn t10_context_fresh() {
    assert_eq!(parse_context_policy("fresh").unwrap(), ContextPolicy::Fresh);
}

#[test]
fn t10_context_invalid() {
    let error = parse_context_policy("unsupported").unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(
        error.message == "--context must be one of continue, compact, fresh",
        "message value matches"
    );
}

#[test]
fn x_parse_bad() {
    for value in ["", "   ", "日本語"] {
        let error = parse_context_policy(value).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert!(
            error.message == "--context must be one of continue, compact, fresh",
            "message value matches"
        );
    }
}

#[test]
fn x_steer_default() {
    assert!(may_steer(None));
    assert!(may_steer(Some(ContextPolicy::Continue)));
}

#[test]
fn t10_compact_never_steers() {
    assert!(!may_steer(Some(ContextPolicy::Compact)));
}

#[test]
fn t10_fresh_never_steers() {
    assert!(!may_steer(Some(ContextPolicy::Fresh)));
}

#[test]
fn x_sender_cases() {
    assert!(!sender_may_send_as("", "agent:bob"));
    assert!(!sender_may_send_as("   ", "agent:bob"));
    assert!(!sender_may_send_as("robot:x", "agent:bob"));
    assert!(sender_may_send_as("human:天", "agent:bob"));
    assert!(!sender_may_send_as("agent:bob", ""));
    assert!(!sender_may_send_as("agent:bob", "   "));
    assert!(!sender_may_send_as("agent:bob", "agent:carol"));
    assert!(!sender_may_send_as("agent:bob", "agent:天"));
}

#[test]
fn t10_agent_sends_as_self() {
    assert!(sender_may_send_as("agent:bob", "bob"));
}

#[test]
fn t10_human_names_sender() {
    assert!(sender_may_send_as("human:alice", "agent:bob"));
}

#[test]
fn t10_model_claim_names_no_sender() {
    assert!(!sender_may_send_as("model:atlas", "agent:bob"));
    assert!(!sender_may_send_as("model:", "agent:bob"));
    assert!(!sender_may_send_as("model:  ", "agent:bob"));
}

#[test]
fn x_sender_from_self() {
    assert!(sender_may_send_as("agent:bob", "bob"));
}

mod fixtures {
    #![allow(dead_code)]

    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};
    use wefton_contracts::usage_records::UsageBinding;
    use wefton_feature_ports::agents::{AgentLockHandle, AgentLockRequest, AgentService};
    use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
    use wefton_messages::task_lifecycle::TaskLifecycle;
    use wefton_messages::task_lifecycle::task_lifecycle;
    use wefton_state_ports::store::{DurableCommit, InsertRecord, StatePorts, StoredRecord};

    fn fake_error(code: ErrorCode, message: &str) -> WeftonError {
        WeftonError {
            code,
            message: message.to_string(),
            details: BTreeMap::new(),
        }
    }

    #[derive(Default)]
    struct FakeStore {
        records: Mutex<BTreeMap<(String, String), StoredRecord>>,
        lock_active: Arc<std::sync::atomic::AtomicBool>,
        operations: Mutex<Vec<(String, bool)>>,
    }

    mod batch {
        include!("common/fake_batch.rs");
    }

    impl wefton_state_ports::store::StorePort for FakeStore {
        fn commit_batch(
            &self,
            changes: &[wefton_state_ports::store::AuditedChange],
        ) -> Result<DurableCommit<()>, WeftonError> {
            batch::apply(self, changes)?;
            self.operations.lock().unwrap().push((
                format!("insert:batch-{}", changes.len()),
                self.lock_active.load(std::sync::atomic::Ordering::SeqCst),
            ));
            Ok(DurableCommit { value: () })
        }

        #[rustfmt::skip]
        fn commit_audited(&self, _changes: &[wefton_state_ports::store::AuditedChange], _obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<wefton_state_ports::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "audited commit not implemented".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audited_commit_not_implemented".to_string()))]) }) }
        fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
            let key = (collection.to_string(), id.to_string());
            self.operations.lock().unwrap().push((
                format!("get:{id}"),
                self.lock_active.load(std::sync::atomic::Ordering::SeqCst),
            ));
            Ok(self.records.lock().unwrap().get(&key).cloned())
        }

        fn list(
            &self,
            collection: &str,
            predicate: &dyn Fn(&StoredRecord) -> bool,
        ) -> Result<Vec<StoredRecord>, WeftonError> {
            self.operations.lock().unwrap().push((
                format!("list:{collection}"),
                self.lock_active.load(std::sync::atomic::Ordering::SeqCst),
            ));
            let locked = self.records.lock().unwrap();
            let mut out: Vec<StoredRecord> = Vec::new();
            for ((name, _), record) in locked.iter() {
                if name == collection && predicate(record) {
                    out.push(record.clone());
                }
            }
            out.sort_by(|left, right| left.id.cmp(&right.id));
            Ok(out)
        }

        fn insert(
            &self,
            collection: &str,
            record: &InsertRecord,
        ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
            self.operations.lock().unwrap().push((
                format!("insert:{}", record.id),
                self.lock_active.load(std::sync::atomic::Ordering::SeqCst),
            ));
            let mut locked = self.records.lock().unwrap();
            let key = (collection.to_string(), record.id.clone());
            if locked.contains_key(&key) {
                return Err(fake_error(ErrorCode::Conflict, "record already exists"));
            }
            let stored = StoredRecord {
                id: record.id.clone(),
                version: 1,
                fields: record.fields.clone(),
            };
            locked.insert(key, stored.clone());
            Ok(DurableCommit { value: stored })
        }

        fn update(
            &self,
            collection: &str,
            id: &str,
            expected_version: Option<u64>,
            mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
        ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
            self.operations.lock().unwrap().push((
                format!("update:{id}"),
                self.lock_active.load(std::sync::atomic::Ordering::SeqCst),
            ));
            let mut locked = self.records.lock().unwrap();
            let key = (collection.to_string(), id.to_string());
            let current = match locked.get(&key) {
                Some(record) => record.clone(),
                None => return Err(fake_error(ErrorCode::NotFound, "record not found")),
            };
            if let Some(version) = expected_version
                && version != current.version
            {
                return Err(fake_error(ErrorCode::Conflict, "version conflict"));
            }
            let mut working = current.clone();
            match mutator(&mut working)? {
                Some(next) => {
                    let mut committed = next;
                    committed.id.clone_from(&current.id);
                    committed.version = current.version + 1;
                    locked.insert(key, committed.clone());
                    Ok(DurableCommit { value: committed })
                }
                None => Ok(DurableCommit { value: current }),
            }
        }

        fn update_many(
            &self,
            collection: &str,
            patches: &[wefton_state_ports::store::VersionedPatch],
        ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
            let mut locked = self.records.lock().unwrap();
            let mut out = Vec::with_capacity(patches.len());
            for patch in patches {
                let key = (collection.to_string(), patch.id.clone());
                let mut next = match locked.get(&key) {
                    Some(record) => record.clone(),
                    None => return Err(fake_error(ErrorCode::NotFound, "record not found")),
                };
                if patch.version != next.version {
                    return Err(fake_error(ErrorCode::Conflict, "version conflict"));
                }
                for (field, value) in &patch.patch {
                    next.fields.insert(field.clone(), value.clone());
                }
                next.version += 1;
                locked.insert(key, next.clone());
                out.push(next);
            }
            Ok(DurableCommit { value: out })
        }

        fn delete(
            &self,
            collection: &str,
            id: &str,
            expected_version: Option<u64>,
        ) -> Result<DurableCommit<bool>, WeftonError> {
            let key = (collection.to_string(), id.to_string());
            let mut records = self.records.lock().unwrap();
            if let Some(version) = expected_version
                && records
                    .get(&key)
                    .is_some_and(|record| record.version != version)
            {
                return Err(fake_error(ErrorCode::Conflict, "version conflict"));
            }
            Ok(DurableCommit {
                value: records.remove(&key).is_some(),
            })
        }

        fn prune(
            &self,
            collection: &str,
            predicate: &dyn Fn(&StoredRecord) -> bool,
            dry_run: bool,
        ) -> Result<Vec<String>, WeftonError> {
            let mut locked = self.records.lock().unwrap();
            let mut ids = Vec::new();
            for ((name, id), record) in locked.iter() {
                if name == collection && predicate(record) {
                    ids.push(id.clone());
                }
            }
            if !dry_run {
                for id in &ids {
                    locked.remove(&(collection.to_string(), id.clone()));
                }
            }
            Ok(ids)
        }

        fn archive_and_prune(
            &self,
            collection: &str,
            archive_collection: &str,
            predicate: &dyn Fn(&StoredRecord) -> bool,
            summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
        ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
            let ids = self.prune(collection, predicate, true)?;
            for id in &ids {
                let record = self
                    .get(collection, id)?
                    .ok_or_else(|| fake_error(ErrorCode::NotFound, "record not found"))?;
                let archived = summarize(&record)?;
                self.insert(archive_collection, &archived)?;
                self.delete(collection, id, None)?;
            }
            Ok(DurableCommit { value: ids })
        }

        fn acquire_file_lock(
            &self,
            _lock_file: &std::path::Path,
            _options: &wefton_state_ports::store::LockOptions,
        ) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
            self.lock_active
                .store(true, std::sync::atomic::Ordering::SeqCst);
            self.operations
                .lock()
                .unwrap()
                .push(("lock".to_string(), true));
            let lock: Box<dyn wefton_state_ports::store::AdvisoryLock> = Box::new(FakeLock {
                active: self.lock_active.clone(),
            });
            Ok(lock)
        }
    }

    struct FakeLock {
        active: Arc<std::sync::atomic::AtomicBool>,
    }

    impl Drop for FakeLock {
        fn drop(&mut self) {
            self.active
                .store(false, std::sync::atomic::Ordering::SeqCst);
        }
    }

    impl wefton_state_ports::store::AdvisoryLock for FakeLock {
        fn touch(&self) -> Result<(), WeftonError> {
            Ok(())
        }
        fn release(self: Box<Self>) -> Result<(), WeftonError> {
            Ok(())
        }
    }

    #[derive(Default)]
    struct FakeAudit {
        events: Mutex<Vec<JsonValue>>,
        fail_append: std::sync::atomic::AtomicBool,
    }

    impl wefton_state_ports::audit::AuditPort for FakeAudit {
        fn read_tail(
            &self,
            _limit: usize,
            _on_read: &mut dyn FnMut(u64),
        ) -> Result<Vec<wefton_state_ports::audit::AuditRecord>, WeftonError> {
            Ok(Vec::new())
        }
        fn read_since(
            &self,
            _after_seq: u64,
            _on_read: &mut dyn FnMut(u64),
        ) -> Result<Vec<wefton_state_ports::audit::AuditRecord>, WeftonError> {
            Ok(Vec::new())
        }
        fn append(
            &self,
            event: &wefton_state_ports::audit::SanitizedAuditEvent,
            _on_read: &mut dyn FnMut(u64),
        ) -> Result<wefton_state_ports::audit::AuditRecord, WeftonError> {
            if self.fail_append.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(fake_error(ErrorCode::Unsupported, "audit unavailable"));
            }
            self.events
                .lock()
                .unwrap()
                .push(wefton_state_ports::audit::sanitized_audit_event_value(event).clone());
            Ok(wefton_state_ports::audit::AuditRecord {
                seq: 0,
                ts: std::time::SystemTime::UNIX_EPOCH,
                actor: String::new(),
                action: String::new(),
                scope: JsonValue::Null,
                correlation_id: JsonValue::Null,
                data: JsonValue::Null,
                prev_hash: String::new(),
                hash: String::new(),
                raw: wefton_foundation::core_error::JsonValue::Null,
            })
        }
        fn verify(
            &self,
            _options: &wefton_state_ports::audit::AuditVerifyOptions,
            _on_read: &mut dyn FnMut(u64),
        ) -> Result<wefton_state_ports::audit::AuditVerification, WeftonError> {
            Ok(wefton_state_ports::audit::AuditVerification {
                ok: true,
                count: 0,
                broken_at: None,
                file: None,
                seq: None,
                reason: None,
            })
        }
        fn archive(
            &self,
            _request: &wefton_state_ports::audit::AuditArchiveRequest,
            _on_read: &mut dyn FnMut(u64),
        ) -> Result<wefton_state_ports::audit::AuditArchiveResult, WeftonError> {
            Ok(wefton_state_ports::audit::AuditArchiveResult { moved: Vec::new() })
        }
    }

    #[derive(Default)]
    struct FakeFs;

    impl wefton_state_ports::filesystem::FilesystemPort for FakeFs {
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
            _path: &std::path::Path,
        ) -> Result<wefton_state_ports::filesystem::EntryStat, WeftonError> {
            Err(fake_error(
                ErrorCode::Unsupported,
                "fake filesystem unavailable",
            ))
        }
        fn real_path(&self, _path: &std::path::Path) -> Result<std::path::PathBuf, WeftonError> {
            Err(fake_error(
                ErrorCode::Unsupported,
                "fake filesystem unavailable",
            ))
        }
        fn readable_dir(&self, _path: &std::path::Path) -> Result<bool, WeftonError> {
            Ok(false)
        }
        fn checked_path(
            &self,
            _path: &std::path::Path,
            _allow_missing: bool,
        ) -> Result<Box<dyn wefton_state_ports::filesystem::PinnedEntry>, WeftonError> {
            Err(fake_error(
                ErrorCode::Unsupported,
                "fake filesystem unavailable",
            ))
        }
        fn acquire(
            &self,
            _request: &wefton_state_ports::filesystem::AcquisitionRequest,
        ) -> Result<Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>, WeftonError>
        {
            Err(fake_error(
                ErrorCode::Unsupported,
                "fake filesystem unavailable",
            ))
        }
    }

    #[derive(Default)]
    struct FakeCreds;

    impl wefton_state_ports::credentials::CredentialPort for FakeCreds {
        fn save(
            &self,
            _context: &wefton_contracts::usage_records::UsageLaunchContext,
            _value: &[u8],
        ) -> Result<
            wefton_state_ports::store::DurableCommit<
                wefton_state_ports::credentials::CredentialReference,
            >,
            WeftonError,
        > {
            Err(fake_error(
                ErrorCode::Unsupported,
                "fake credentials unavailable",
            ))
        }
        fn acquire(
            &self,
            _reference: &wefton_state_ports::credentials::CredentialReference,
            _context: &wefton_contracts::usage_records::UsageLaunchContext,
        ) -> Result<Box<dyn wefton_state_ports::credentials::CredentialLease>, WeftonError>
        {
            Err(fake_error(
                ErrorCode::Unsupported,
                "fake credentials unavailable",
            ))
        }
    }

    #[derive(Default)]
    struct FakeState {
        store: FakeStore,
        audit: FakeAudit,
        filesystem: FakeFs,
        credentials: FakeCreds,
    }

    impl wefton_state_ports::store::StatePorts for FakeState {
        fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
            &self.store
        }
        fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
            &self.audit
        }
        fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
            &self.filesystem
        }
        fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
            &self.credentials
        }
        fn project_store(
            &self,
            _project_id: &str,
        ) -> Result<&dyn wefton_state_ports::store::StorePort, WeftonError> {
            Ok(&self.store)
        }
    }

    #[derive(Default)]
    pub struct FakeAgents {
        pub retired_dispatcher: std::sync::atomic::AtomicBool,
        leaders: Mutex<BTreeMap<String, String>>,
        members: Mutex<BTreeMap<String, Vec<String>>>,
    }

    impl FakeAgents {
        fn set_leader(&self, project: &str, agent: &str) {
            self.leaders
                .lock()
                .unwrap()
                .insert(project.to_string(), agent.to_string());
        }
        fn add_member(&self, project: &str, agent: &str) {
            let mut members = self.members.lock().unwrap();
            members
                .entry(project.to_string())
                .or_default()
                .push(agent.to_string());
        }
        fn binding(project: &str, agent: &str) -> UsageBinding {
            UsageBinding {
                project_id: project.to_string(),
                runtime_or_route_id: agent.to_string(),
                opaque_source_binding: "fake-binding".to_string(),
                pool_model_associations: Vec::new(),
                selected_at: std::time::SystemTime::UNIX_EPOCH,
                assigned_at: None,
                statuses: BTreeMap::new(),
                agent_id: Some(agent.to_string()),
                current_turn: None,
                latest_admitted_turn_start: None,
                configured: true,
            }
        }
    }

    struct FakeAgentLock;

    impl AgentLockHandle for FakeAgentLock {
        fn path(&self) -> std::path::PathBuf {
            std::path::PathBuf::from("/fake/agent.lock")
        }
        fn token(&self) -> String {
            "fake-token".to_string()
        }
        fn lost(&self) -> bool {
            false
        }
        fn is_held(&self) -> bool {
            true
        }
        fn heartbeat(&self) -> Result<(), WeftonError> {
            Ok(())
        }
        fn release(self: Box<Self>) -> Result<(), WeftonError> {
            Ok(())
        }
    }

    impl AgentService for FakeAgents {
        fn roster(&self, project_id: &str) -> Result<Vec<UsageBinding>, WeftonError> {
            let members = self.members.lock().unwrap();
            let ids = members.get(project_id).cloned().unwrap_or_default();
            Ok(ids
                .iter()
                .map(|agent| Self::binding(project_id, agent))
                .collect())
        }
        fn current_leader(&self, project_id: &str) -> Result<Option<String>, WeftonError> {
            Ok(self.leaders.lock().unwrap().get(project_id).cloned())
        }
        fn admitted_work(
            &self,
            _project_id: &str,
        ) -> Result<Vec<wefton_feature_ports::agents::AdmittedWorkSummary>, WeftonError> {
            Ok(Vec::new())
        }
        fn bindings(&self, _project_id: &str) -> Result<Vec<UsageBinding>, WeftonError> {
            Ok(Vec::new())
        }
        fn capabilities(
            &self,
            _runtime_id: &str,
        ) -> Result<Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>, WeftonError>
        {
            Ok(Vec::new())
        }
        fn wait_agent_lock(
            &self,
            _request: &AgentLockRequest,
            _wait: std::time::Duration,
        ) -> Result<Box<dyn AgentLockHandle>, WeftonError> {
            let lock: Box<dyn AgentLockHandle> = Box::new(FakeAgentLock);
            Ok(lock)
        }
        fn get_agent(&self, agent_id: &str) -> Result<JsonValue, WeftonError> {
            if agent_id == "worker-1" || agent_id == "worker-2" {
                return Ok(JsonValue::Object(BTreeMap::from([
                    ("id".into(), JsonValue::String(agent_id.into())),
                    (
                        "status".into(),
                        JsonValue::String(
                            if agent_id == "worker-1"
                                && self
                                    .retired_dispatcher
                                    .load(std::sync::atomic::Ordering::SeqCst)
                            {
                                "RETIRED"
                            } else {
                                "IDLE"
                            }
                            .into(),
                        ),
                    ),
                    (
                        "role".into(),
                        JsonValue::String(
                            if agent_id == "worker-1" {
                                "dispatcher"
                            } else {
                                "worker"
                            }
                            .into(),
                        ),
                    ),
                    ("projectId".into(), JsonValue::String(PROJECT.into())),
                ])));
            }
            Err(fake_error(
                ErrorCode::Unsupported,
                "fake agent operation unavailable",
            ))
        }
        fn resolve_agent_id(
            &self,
            _reference: &str,
            _project_id: Option<&str>,
        ) -> Result<String, WeftonError> {
            Err(fake_error(
                ErrorCode::Unsupported,
                "fake agent operation unavailable",
            ))
        }
        fn list_agent_rows(
            &self,
            _project_id: &str,
            _status: Option<&str>,
            _role: Option<&str>,
            _all: bool,
        ) -> Result<Vec<JsonValue>, WeftonError> {
            Err(fake_error(
                ErrorCode::Unsupported,
                "fake agent operation unavailable",
            ))
        }
        fn spawn_agent(
            &self,
            _request: &wefton_feature_ports::agents::SpawnRequest,
        ) -> Result<JsonValue, WeftonError> {
            Err(fake_error(
                ErrorCode::Unsupported,
                "fake agent operation unavailable",
            ))
        }
        fn retire_agent(
            &self,
            _request: &wefton_feature_ports::agents::RetireRequest,
        ) -> Result<Vec<JsonValue>, WeftonError> {
            Err(fake_error(
                ErrorCode::Unsupported,
                "fake agent operation unavailable",
            ))
        }
        fn get_agent_refs(&self, _agent_id: &str) -> Result<Vec<JsonValue>, WeftonError> {
            Err(fake_error(
                ErrorCode::Unsupported,
                "fake agent operation unavailable",
            ))
        }
        fn inspect_agent(&self, _agent_id: &str, _limit: u32) -> Result<JsonValue, WeftonError> {
            Err(fake_error(
                ErrorCode::Unsupported,
                "fake agent operation unavailable",
            ))
        }
        fn leader_status(&self, _project_id: &str) -> Result<JsonValue, WeftonError> {
            Err(fake_error(
                ErrorCode::Unsupported,
                "fake agent operation unavailable",
            ))
        }
        fn transfer_leadership(
            &self,
            _project_id: &str,
            _actor: &str,
            _target_agent_id: &str,
            _expected_epoch: u64,
        ) -> Result<JsonValue, WeftonError> {
            Err(fake_error(
                ErrorCode::Unsupported,
                "fake agent operation unavailable",
            ))
        }
        fn insights_for(
            &self,
            _project_id: &str,
            _actor: &str,
            _since: Option<&str>,
            _group_by: &[String],
            _min_sample: u64,
        ) -> Result<JsonValue, WeftonError> {
            Err(fake_error(
                ErrorCode::Unsupported,
                "fake agent operation unavailable",
            ))
        }
        fn say_agent(
            &self,
            _request: &wefton_feature_ports::messages::SayRequest,
        ) -> Result<JsonValue, WeftonError> {
            Err(fake_error(
                ErrorCode::Unsupported,
                "fake agent operation unavailable",
            ))
        }
        fn ask_agent(
            &self,
            _request: &wefton_feature_ports::sessions::AskRequest,
        ) -> Result<JsonValue, WeftonError> {
            Err(fake_error(
                ErrorCode::Unsupported,
                "fake agent operation unavailable",
            ))
        }
        fn begin_ask(
            &self,
            _request: &wefton_feature_ports::sessions::AskRequest,
        ) -> Result<JsonValue, WeftonError> {
            Err(fake_error(
                ErrorCode::Unsupported,
                "fake agent operation unavailable",
            ))
        }
        fn wait_run(
            &self,
            _run_id: &str,
            _timeout: std::time::Duration,
        ) -> Result<JsonValue, WeftonError> {
            Err(fake_error(
                ErrorCode::Unsupported,
                "fake agent operation unavailable",
            ))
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
            Err(fake_error(
                ErrorCode::Unsupported,
                "fake agent operation unavailable",
            ))
        }
        fn request_status(
            &self,
            _project_id: &str,
            _request_message_id: &str,
        ) -> Result<JsonValue, WeftonError> {
            Err(fake_error(
                ErrorCode::Unsupported,
                "fake agent operation unavailable",
            ))
        }
        fn runner_status(&self, _project_id: &str, _actor: &str) -> Result<JsonValue, WeftonError> {
            Err(fake_error(
                ErrorCode::Unsupported,
                "fake agent operation unavailable",
            ))
        }
        fn active_worktree_count(&self, _project_id: &str) -> Result<usize, WeftonError> {
            Err(fake_error(
                ErrorCode::Unsupported,
                "fake agent operation unavailable",
            ))
        }
    }

    pub struct FakeClock {
        millis: std::sync::atomic::AtomicU64,
    }

    impl Default for FakeClock {
        fn default() -> Self {
            Self {
                millis: std::sync::atomic::AtomicU64::new(1_760_000_000_000),
            }
        }
    }

    impl wefton_execution_ports::clock::ClockPort for FakeClock {
        fn now(&self) -> std::time::SystemTime {
            let sentinel = std::time::UNIX_EPOCH
                .checked_add(std::time::Duration::from_millis(253_402_300_800_000))
                .expect("fixed year 10000 sentinel is representable");
            std::time::UNIX_EPOCH
                .checked_add(std::time::Duration::from_millis(
                    self.millis.load(std::sync::atomic::Ordering::SeqCst),
                ))
                .unwrap_or(sentinel)
        }

        fn sleep(&self, _ms: u64) {}

        fn reconcile_clock(
            &self,
            _clock: &wefton_contracts::platform_policy_records::OperationClock,
        ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError>
        {
            Err(fake_error(
                ErrorCode::Unsupported,
                "fake clock reconciliation unavailable",
            ))
        }
    }

    pub struct Fx {
        state: Arc<FakeState>,
        pub agents: Arc<FakeAgents>,
        pub tasks: TaskLifecycle,
        pub clock: Arc<FakeClock>,
        _review_graph: wefton_feature_ports::compose::ServiceGraph,
    }

    pub const PROJECT: &str = "proj-demo";
    pub const LEAD: &str = "agent:lead-1";
    pub const LEAD_ID: &str = "lead-1";
    pub const WORKER: &str = "agent:worker-1";
    pub const WORKER_ID: &str = "worker-1";
    pub const WORKER2_ID: &str = "worker-2";
    pub const HUMAN: &str = "human:op";

    pub fn fx() -> Fx {
        fx_custom(Some(LEAD_ID), &[LEAD_ID, WORKER_ID, WORKER2_ID, "other-1"])
    }

    pub fn fx_custom(leader: Option<&str>, members: &[&str]) -> Fx {
        let state = Arc::new(FakeState::default());
        let agents = Arc::new(FakeAgents::default());
        if let Some(name) = leader {
            agents.set_leader(PROJECT, name);
        }
        for member in members {
            agents.add_member(PROJECT, member);
        }
        let clock = Arc::new(FakeClock::default());
        let graph_for_review = wefton_feature_ports::compose::service_graph(1).expect("test graph");
        let tasks = task_lifecycle(
            state.clone(),
            agents.clone(),
            std::sync::Arc::new(wefton_feature_ports::compose::service_handles(
                &graph_for_review,
            )),
            clock.clone(),
        );
        Fx {
            state,
            agents,
            tasks,
            clock,
            _review_graph: graph_for_review,
        }
    }

    fn put(fields: &mut BTreeMap<String, JsonValue>, key: &str, value: JsonValue) {
        fields.insert(key.to_string(), value);
    }

    pub fn raw_set(fx: &Fx, id: &str, key: &str, value: JsonValue) {
        fx.state
            .store()
            .update("tasks", id, None, &mut |record| {
                put(&mut record.fields, key, value.clone());
                Ok(Some(record.clone()))
            })
            .unwrap();
    }

    pub fn raw_task(fx: &Fx, id: &str, state: &str, assignee: Option<&str>, deps: &[String]) {
        let mut fields = BTreeMap::new();
        put(
            &mut fields,
            "projectId",
            JsonValue::String(PROJECT.to_string()),
        );
        put(&mut fields, "creator", JsonValue::String(HUMAN.to_string()));
        put(
            &mut fields,
            "assignee",
            match assignee {
                Some(name) => JsonValue::String(name.to_string()),
                None => JsonValue::Null,
            },
        );
        put(&mut fields, "directiveSource", JsonValue::Null);
        put(&mut fields, "meta", JsonValue::Null);
        put(&mut fields, "role", JsonValue::Null);
        put(
            &mut fields,
            "description",
            JsonValue::String("Implement the requested change".to_string()),
        );
        put(
            &mut fields,
            "acceptanceCriteria",
            JsonValue::Array(vec![JsonValue::String("Result verified".to_string())]),
        );
        put(
            &mut fields,
            "dependencies",
            JsonValue::Array(
                deps.iter()
                    .map(|dep| JsonValue::String(dep.clone()))
                    .collect(),
            ),
        );
        put(&mut fields, "state", JsonValue::String(state.to_string()));
        put(&mut fields, "cancelReason", JsonValue::Null);
        put(
            &mut fields,
            "attempt",
            JsonValue::Number(JsonNumber::Unsigned(0)),
        );
        put(
            &mut fields,
            "maxAttempt",
            JsonValue::Number(JsonNumber::Unsigned(3)),
        );
        put(
            &mut fields,
            "reportedArtifacts",
            JsonValue::Array(Vec::new()),
        );
        put(&mut fields, "reportedChecks", JsonValue::Array(Vec::new()));
        put(&mut fields, "checks", JsonValue::Array(Vec::new()));
        put(&mut fields, "runnerEvidence", JsonValue::Null);
        put(&mut fields, "summary", JsonValue::Null);
        put(
            &mut fields,
            "createdAt",
            JsonValue::String("1970-01-01T00:00:01.000Z".into()),
        );
        put(
            &mut fields,
            "updatedAt",
            JsonValue::String("1970-01-01T00:00:01.000Z".into()),
        );
        put(
            &mut fields,
            "reportRevision",
            JsonValue::Number(JsonNumber::Unsigned(0)),
        );
        put(&mut fields, "blocked", JsonValue::Bool(false));
        put(&mut fields, "closeNote", JsonValue::Null);
        put(&mut fields, "reviews", JsonValue::Array(Vec::new()));
        put(&mut fields, "reviewerAgentId", JsonValue::Null);
        put(
            &mut fields,
            "reworkRound",
            JsonValue::Number(JsonNumber::Unsigned(0)),
        );
        put(&mut fields, "reworkLimitReached", JsonValue::Bool(false));
        put(&mut fields, "lastReworkFindings", JsonValue::Null);
        put(&mut fields, "lastReworkReviewer", JsonValue::Null);
        put(&mut fields, "reviewCopy", JsonValue::Null);
        fx.state
            .store()
            .insert(
                "tasks",
                &InsertRecord {
                    id: id.to_string(),
                    fields,
                },
            )
            .unwrap();
    }

    pub fn audit_events(fx: &Fx) -> Vec<JsonValue> {
        fx.state.audit.events.lock().unwrap().clone()
    }

    pub fn fail_audit(fx: &Fx) {
        fx.state
            .audit
            .fail_append
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn message_count(fx: &Fx) -> usize {
        fx.state.store().list("messages", &|_| true).unwrap().len()
    }

    pub fn sender(fx: &Fx) -> wefton_messages::msg_send::MessageSender {
        wefton_messages::msg_send::message_sender(
            fx.state.clone(),
            fx.agents.clone(),
            fx.tasks.clone(),
            fx.clock.clone(),
        )
    }
}

fn request() -> wefton_messages::msg_send::SendRequest {
    wefton_messages::msg_send::SendRequest {
        project_id: fixtures::PROJECT.to_string(),
        from: fixtures::WORKER_ID.to_string(),
        to: fixtures::LEAD_ID.to_string(),
        message_type: wefton_contracts::proto_vocab::MessageType::Info,
        body: std::collections::BTreeMap::new(),
        task_id: None,
        response_required: false,
        idempotency_key: "key-one".to_string(),
        priority: None,
        context_policy: None,
        actor: fixtures::WORKER.to_string(),
    }
}

#[test]
fn x_msg_ok() {
    let fx = fixtures::fx();
    let sender = fixtures::sender(&fx);
    let result = wefton_messages::msg_send::send_message(&sender, &request()).unwrap();
    assert_eq!(result.record.seq, 1);
    assert!(result.record.envelope.task_id.is_none());
    assert_eq!(
        result.record.delivery_state,
        wefton_contracts::proto_vocab::DeliveryState::Queued
    );
}

#[test]
fn x_msg_bad_key() {
    let fx = fixtures::fx();
    let sender = fixtures::sender(&fx);
    for key in ["", "   "] {
        let mut input = request();
        input.idempotency_key = key.to_string();
        let error = wefton_messages::msg_send::send_message(&sender, &input).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert!(
            error.message == "idempotencyKey must be a non-empty string",
            "message value matches"
        );
    }
}

#[test]
fn t10_actor_sender_mismatch() {
    let fx = fixtures::fx();
    let sender = fixtures::sender(&fx);
    let mut input = request();
    input.actor = fixtures::LEAD.to_string();
    let error = wefton_messages::msg_send::send_message(&sender, &input).unwrap_err();
    assert!(
        error.details.get("reason")
            == Some(&wefton_foundation::core_error::JsonValue::String(
                "message_sender_actor_mismatch".to_string()
            )),
        "structured reason"
    );
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert!(
        error.message
            == "an agent may send only as itself with reason message_sender_actor_mismatch",
        "message value matches"
    );
}

#[test]
fn t10_same_key_same_content() {
    let fx = fixtures::fx();
    let sender = fixtures::sender(&fx);
    let first = wefton_messages::msg_send::send_message(&sender, &request()).unwrap();
    let second = wefton_messages::msg_send::send_message(&sender, &request()).unwrap();
    assert_eq!(first.record.id, second.record.id);
    assert_eq!(first.record.seq, second.record.seq);
    assert!(first.record == second.record, "replayed records match");
    assert_eq!(fixtures::message_count(&fx), 1);
}

#[test]
fn t10_key_reuse_conflict() {
    let fx = fixtures::fx();
    let sender = fixtures::sender(&fx);
    wefton_messages::msg_send::send_message(&sender, &request()).unwrap();
    let mut input = request();
    input.body.insert(
        "changed".to_string(),
        wefton_foundation::core_error::JsonValue::Bool(true),
    );
    let error = wefton_messages::msg_send::send_message(&sender, &input).unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(
        error.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "idempotency_key_reused".into()
        ))
    );
    assert!(
        error.message == "idempotency key reused with different content",
        "message value matches"
    );
    assert_eq!(fixtures::message_count(&fx), 1);
}

#[test]
fn t10_send_message_id_reuse_has_its_own_reason() {
    let fx = fixtures::fx();
    let sender = fixtures::sender(&fx);
    let mut input = request();
    let id = "msg_11111111111111111111111111111111";
    wefton_messages::msg_send::send_message_with_id(&sender, &input, id).unwrap();
    input.idempotency_key = "different-key".into();
    input.body.insert(
        "changed".into(),
        wefton_foundation::core_error::JsonValue::Bool(true),
    );
    let error = wefton_messages::msg_send::send_message_with_id(&sender, &input, id).unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(error.message, "message id reused with different content");
    assert_eq!(
        error.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "message_id_reused".into()
        ))
    );
    assert_eq!(fixtures::message_count(&fx), 1);
}

#[test]
fn x_msg_unknown_task() {
    let fx = fixtures::fx();
    let sender = fixtures::sender(&fx);
    let input = assignment("missing");
    let error = wefton_messages::msg_send::send_message(&sender, &input).unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert!(error.message == "task not found", "message value matches");
}

fn assignment(id: &str) -> wefton_messages::msg_send::SendRequest {
    let mut input = request();
    input.from = fixtures::LEAD_ID.to_string();
    input.actor = fixtures::LEAD.to_string();
    input.message_type = wefton_contracts::proto_vocab::MessageType::TaskAssign;
    input.task_id = Some(id.to_string());
    input
}

fn closed_error(state: &str) -> wefton_foundation::core_error::WeftonError {
    let fx = fixtures::fx();
    fixtures::raw_task(&fx, "task-1", state, None, &[]);
    wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &assignment("task-1"))
        .unwrap_err()
}

#[test]
fn t09_assign_closed_table() {
    struct Case {
        name: &'static str,
        status: &'static str,
        expected: &'static str,
    }
    const CASES: &[Case] = &[
        Case {
            name: "t09_assign_done_refused",
            status: "DONE",
            expected: "task task-1 is DONE and cannot be reopened with reason task_closed",
        },
        Case {
            name: "t09_assign_cancelled_refused",
            status: "CANCELLED",
            expected: "task task-1 is CANCELLED and cannot be reopened with reason task_closed",
        },
        Case {
            name: "t09_assign_failed_refused",
            status: "FAILED",
            expected: "task task-1 is FAILED and cannot be reopened with reason task_closed",
        },
    ];
    crate::check_cases(
        CASES,
        |case| case.name,
        |case| {
            let error = closed_error(case.status);
            assert!(
                error.details.get("reason")
                    == Some(&wefton_foundation::core_error::JsonValue::String(
                        "task_closed".to_string()
                    )),
                "case {}: structured reason",
                case.name
            );
            assert_eq!(error.code, ErrorCode::Conflict, "case {}", case.name);
            assert!(
                error.message == case.expected,
                "case {}: message value matches",
                case.name
            );
        },
    );
}

#[test]
fn t09_assign_reported_reopens() {
    let fx = fixtures::fx();
    fixtures::raw_task(&fx, "task-1", "REPORTED", None, &[]);
    wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &assignment("task-1")).unwrap();
    let task = wefton_messages::task_lifecycle::get_task(&fx.tasks, "task-1").unwrap();
    assert_eq!(
        task.state,
        wefton_contracts::proto_vocab::TaskState::Assigned
    );
    assert!(fixtures::audit_events(&fx).iter().any(|event| match event {
        wefton_foundation::core_error::JsonValue::Object(fields) =>
            fields.get("action")
                == Some(&wefton_foundation::core_error::JsonValue::String(
                    "task.reopened".to_string()
                )),
        _ => false,
    }));
}

#[test]
fn t09_assign_clears_blocked() {
    let fx = fixtures::fx();
    fixtures::raw_task(&fx, "task-1", "REPORTED", None, &[]);
    fixtures::raw_set(
        &fx,
        "task-1",
        "blocked",
        wefton_foundation::core_error::JsonValue::Bool(true),
    );
    wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &assignment("task-1")).unwrap();
    let task = wefton_messages::task_lifecycle::get_task(&fx.tasks, "task-1").unwrap();
    assert!(!task.blocked);
}

#[test]
fn t09_oracle_followup_reopens() {
    use wefton_foundation::core_error::JsonValue;
    let fx = fixtures::fx();
    fixtures::raw_task(&fx, "task-1", "REPORTED", None, &[]);
    let result =
        wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &assignment("task-1"))
            .unwrap();
    assert_eq!(
        wefton_messages::task_lifecycle::get_task(&fx.tasks, "task-1")
            .unwrap()
            .state,
        wefton_contracts::proto_vocab::TaskState::Assigned
    );
    assert!(fixtures::audit_events(&fx).iter().any(|event| match event {
        JsonValue::Object(fields)
            if fields.get("action") == Some(&JsonValue::String("task.reopened".to_string())) =>
            match fields.get("data") {
                Some(JsonValue::Object(data)) =>
                    data.get("messageId") == Some(&JsonValue::String(result.record.id.clone())),
                _ => false,
            },
        _ => false,
    }));
}

#[test]
fn x_msg_task_assign_ok() {
    let fx = fixtures::fx();
    fixtures::raw_task(&fx, "task-1", "REPORTED", None, &[]);
    let result =
        wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &assignment("task-1"))
            .unwrap();
    assert_eq!(result.record.envelope.task_id.as_deref(), Some("task-1"));
}

#[test]
fn x_assign_cross_project_refused() {
    let fx = fixtures::fx();
    fixtures::raw_task(&fx, "task-1", "REPORTED", None, &[]);
    fixtures::raw_set(
        &fx,
        "task-1",
        "projectId",
        wefton_foundation::core_error::JsonValue::String("other-project".to_string()),
    );
    let input = assignment("task-1");
    let error =
        wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &input).unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert!(error.message == "task not found", "message value matches");
}

#[test]
fn x_assign_nonleader_refused() {
    let fx = fixtures::fx();
    fixtures::raw_task(&fx, "task-1", "REPORTED", None, &[]);
    let mut input = assignment("task-1");
    input.actor = fixtures::WORKER.to_string();
    input.from = fixtures::WORKER_ID.to_string();
    let error =
        wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &input).unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert!(
        error.message == "only a leader or human may assign a task",
        "message value matches"
    );
}

#[test]
fn x_send_ok() {
    let fx = fixtures::fx();
    let result = wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &request())
        .unwrap()
        .record
        .envelope;
    assert!(result.body.is_empty());
    assert_eq!(result.task_id, None);
    assert_eq!(result.idempotency_key, "key-one");
}

#[test]
fn x_send_empty_key() {
    let fx = fixtures::fx();
    let mut input = request();
    input.idempotency_key.clear();
    let error =
        wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &input).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(
        error.message == "idempotencyKey must be a non-empty string",
        "message value matches"
    );
}

#[test]
fn x_send_blank_from() {
    let fx = fixtures::fx();
    let mut input = request();
    input.from = "   ".to_string();
    let error =
        wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &input).unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert!(
        error.message
            == "an agent may send only as itself with reason message_sender_actor_mismatch",
        "message value matches"
    );
}

#[test]
fn x_send_task_assign_ok() {
    let fx = fixtures::fx();
    fixtures::raw_task(&fx, "task-1", "REPORTED", None, &[]);
    let mut input = request();
    input.from = fixtures::LEAD_ID.to_string();
    input.actor = fixtures::LEAD.to_string();
    input.message_type = wefton_contracts::proto_vocab::MessageType::TaskAssign;
    input.task_id = Some("task-1".to_string());
    let result = wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &input)
        .unwrap()
        .record
        .envelope;
    assert_eq!(result.task_id.as_deref(), Some("task-1"));
}

#[test]
fn x_send_unknown_task() {
    let fx = fixtures::fx();
    let mut input = request();
    input.from = fixtures::LEAD_ID.to_string();
    input.actor = fixtures::LEAD.to_string();
    input.message_type = wefton_contracts::proto_vocab::MessageType::TaskAssign;
    input.task_id = Some("missing".to_string());
    let error =
        wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &input).unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert!(error.message == "task not found", "message value matches");
}

#[test]
fn x_send_repeat_key() {
    let fx = fixtures::fx();
    let sender = fixtures::sender(&fx);
    let first = wefton_messages::msg_send::send_message(&sender, &request()).unwrap();
    let second = wefton_messages::msg_send::send_message(&sender, &request()).unwrap();
    assert!(
        first.record.envelope.message_id == second.record.envelope.message_id,
        "message value matches"
    );
    assert_eq!(fixtures::message_count(&fx), 1);
}

#[test]
fn dispatcher_task_assign_requires_matching_binding() {
    let fx = fixtures::fx();
    fixtures::raw_task(&fx, "task-d", "ASSIGNED", Some(fixtures::WORKER2_ID), &[]);
    let mut input = assignment("task-d");
    input.actor = fixtures::WORKER.into();
    input.from = fixtures::WORKER_ID.into();
    input.to = fixtures::WORKER2_ID.into();
    assert_eq!(
        wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &input)
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    fixtures::raw_set(
        &fx,
        "task-d",
        "dispatchedBy",
        wefton_foundation::core_error::JsonValue::String(fixtures::WORKER_ID.into()),
    );
    wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &input)
        .expect("dispatch binding accepted");
}

#[path = "dispatch_binding_cases/mod.rs"]
mod dispatch_binding_cases;

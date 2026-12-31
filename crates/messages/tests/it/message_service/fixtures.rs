#[allow(dead_code)]
#[path = "../common/failure_fs.rs"]
mod failure_fs;
#[path = "fixtures_b.rs"]
mod fixtures_b;
pub use fixtures_b::InputFake;

pub mod fixtures {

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

    #[allow(dead_code)]
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub enum DeliveryFault {
        Read,
        LockTimeout,
        HolderGone,
        Commit,
    }

    #[derive(Default)]
    struct FakeStore {
        records: Mutex<BTreeMap<(String, String), StoredRecord>>,
        lock_active: Arc<std::sync::atomic::AtomicBool>,
        operations: Mutex<Vec<(String, bool)>>,
        delivery_audits: Mutex<Vec<JsonValue>>,
        delivery_fault: Mutex<Option<DeliveryFault>>,
    }

    mod batch {
        include!("../common/fake_batch.rs");
    }

    impl wefton_state_ports::store::StorePort for FakeStore {
        #[rustfmt::skip]
        fn commit_audited(&self, _changes: &[wefton_state_ports::store::AuditedChange], _obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<wefton_state_ports::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "audited commit not implemented".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audited_commit_not_implemented".to_string()))]) }) }
        fn commit_batch(
            &self,
            changes: &[wefton_state_ports::store::AuditedChange],
        ) -> Result<DurableCommit<()>, WeftonError> {
            batch::apply(self, changes)?;
            self.operations.lock().unwrap().push((
                format!("commit_batch:{}", changes.len()),
                self.lock_active.load(std::sync::atomic::Ordering::SeqCst),
            ));
            Ok(DurableCommit { value: () })
        }
        fn commit_audited_at_head(
            &self,
            changes: &[wefton_state_ports::store::AuditedChange],
            obligations: &[wefton_state_ports::store::AuditObligation],
        ) -> Result<DurableCommit<()>, WeftonError> {
            use wefton_state_ports::audit::sanitized_audit_event_value;
            use wefton_state_ports::store::{AuditedChange, validate_audited_batch};
            validate_audited_batch(changes, obligations)?;
            if changes.iter().any(|change| matches!(change, AuditedChange::Replace { collection, .. } if collection == "messages")) {
                if *self.delivery_fault.lock().unwrap() == Some(DeliveryFault::Commit) {
                    return Err(fake_error(ErrorCode::Conflict, "message commit refused"));
                }
                batch::apply(self, changes)?;
            } else {
                // Non-delivery audits belong to the report, not the inbox.
                return self.commit_batch(changes);
            }
            self.delivery_audits.lock().unwrap().extend(
                obligations
                    .iter()
                    .map(|entry| sanitized_audit_event_value(&entry.event).clone()),
            );
            Ok(DurableCommit { value: () })
        }

        fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
            if collection == "messages"
                && *self.delivery_fault.lock().unwrap() == Some(DeliveryFault::Read)
            {
                return Err(fake_error(ErrorCode::IoError, "message read failed"));
            }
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
            let fault = *self.delivery_fault.lock().unwrap();
            if fault == Some(DeliveryFault::LockTimeout) {
                let mut error = fake_error(ErrorCode::IoError, "advisory lock failed");
                error
                    .details
                    .insert("reason".into(), JsonValue::String("lock_timeout".into()));
                return Err(error);
            }
            self.lock_active
                .store(true, std::sync::atomic::Ordering::SeqCst);
            self.operations
                .lock()
                .unwrap()
                .push(("lock".to_string(), true));
            let lock: Box<dyn wefton_state_ports::store::AdvisoryLock> = Box::new(FakeLock {
                active: self.lock_active.clone(),
                holder_gone: fault == Some(DeliveryFault::HolderGone),
            });
            Ok(lock)
        }
    }

    struct FakeLock {
        active: Arc<std::sync::atomic::AtomicBool>,
        holder_gone: bool,
    }

    impl Drop for FakeLock {
        fn drop(&mut self) {
            self.active
                .store(false, std::sync::atomic::Ordering::SeqCst);
        }
    }

    impl wefton_state_ports::store::AdvisoryLock for FakeLock {
        fn touch(&self) -> Result<(), WeftonError> {
            if self.holder_gone {
                let mut error = fake_error(ErrorCode::IoError, "advisory lock failed");
                error.details.insert(
                    "reason".into(),
                    JsonValue::String("lock_ownership_lost".into()),
                );
                return Err(error);
            }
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
        failure_fs: Option<super::failure_fs::FakeFs>,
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
            match &self.failure_fs {
                Some(fs) => fs,
                None => &self.filesystem,
            }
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

    pub type SayCall = (
        String,
        String,
        String,
        Option<String>,
        Option<String>,
        Option<wefton_contracts::proto_vocab::MessageType>,
        Option<String>,
        Option<wefton_contracts::proto_vocab::ContextPolicy>,
    );

    #[derive(Default)]
    pub struct FakeAgents {
        leaders: Mutex<BTreeMap<String, String>>,
        members: Mutex<BTreeMap<String, Vec<String>>>,
        pub calls: std::sync::atomic::AtomicUsize,
        pub fail_say: std::sync::atomic::AtomicBool,
        pub say_calls: Mutex<Vec<SayCall>>,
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
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let members = self.members.lock().unwrap();
            let ids = members.get(project_id).cloned().unwrap_or_default();
            Ok(ids
                .iter()
                .map(|agent| Self::binding(project_id, agent))
                .collect())
        }
        fn current_leader(&self, project_id: &str) -> Result<Option<String>, WeftonError> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(self.leaders.lock().unwrap().get(project_id).cloned())
        }
        fn admitted_work(
            &self,
            _project_id: &str,
        ) -> Result<Vec<wefton_feature_ports::agents::AdmittedWorkSummary>, WeftonError> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(Vec::new())
        }
        fn bindings(&self, _project_id: &str) -> Result<Vec<UsageBinding>, WeftonError> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(Vec::new())
        }
        fn capabilities(
            &self,
            _runtime_id: &str,
        ) -> Result<Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>, WeftonError>
        {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(Vec::new())
        }
        fn wait_agent_lock(
            &self,
            _request: &AgentLockRequest,
            _wait: std::time::Duration,
        ) -> Result<Box<dyn AgentLockHandle>, WeftonError> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let lock: Box<dyn AgentLockHandle> = Box::new(FakeAgentLock);
            Ok(lock)
        }
        fn get_agent(&self, _agent_id: &str) -> Result<JsonValue, WeftonError> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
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
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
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
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err(fake_error(
                ErrorCode::Unsupported,
                "fake agent operation unavailable",
            ))
        }
        fn spawn_agent(
            &self,
            _request: &wefton_feature_ports::agents::SpawnRequest,
        ) -> Result<JsonValue, WeftonError> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err(fake_error(
                ErrorCode::Unsupported,
                "fake agent operation unavailable",
            ))
        }
        fn retire_agent(
            &self,
            _request: &wefton_feature_ports::agents::RetireRequest,
        ) -> Result<Vec<JsonValue>, WeftonError> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err(fake_error(
                ErrorCode::Unsupported,
                "fake agent operation unavailable",
            ))
        }
        fn get_agent_refs(&self, _agent_id: &str) -> Result<Vec<JsonValue>, WeftonError> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err(fake_error(
                ErrorCode::Unsupported,
                "fake agent operation unavailable",
            ))
        }
        fn inspect_agent(&self, _agent_id: &str, _limit: u32) -> Result<JsonValue, WeftonError> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err(fake_error(
                ErrorCode::Unsupported,
                "fake agent operation unavailable",
            ))
        }
        fn leader_status(&self, _project_id: &str) -> Result<JsonValue, WeftonError> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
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
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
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
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err(fake_error(
                ErrorCode::Unsupported,
                "fake agent operation unavailable",
            ))
        }
        fn say_agent(
            &self,
            request: &wefton_feature_ports::messages::SayRequest,
        ) -> Result<JsonValue, WeftonError> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.say_calls.lock().unwrap().push((
                request.agent.clone(),
                request.text.clone(),
                request.actor.clone(),
                request.project_id.clone(),
                request.from.clone(),
                request.message_type.clone(),
                request.request_id.clone(),
                request.context.clone(),
            ));
            if self.fail_say.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(WeftonError {
                    code: ErrorCode::Conflict,
                    message: "agent refused".into(),
                    details: BTreeMap::from([(
                        "reason".into(),
                        JsonValue::String("agent_refused".into()),
                    )]),
                });
            }
            Ok(JsonValue::String("agent reply".into()))
        }
        fn ask_agent(
            &self,
            _request: &wefton_feature_ports::sessions::AskRequest,
        ) -> Result<JsonValue, WeftonError> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err(fake_error(
                ErrorCode::Unsupported,
                "fake agent operation unavailable",
            ))
        }
        fn begin_ask(
            &self,
            _request: &wefton_feature_ports::sessions::AskRequest,
        ) -> Result<JsonValue, WeftonError> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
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
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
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
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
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
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err(fake_error(
                ErrorCode::Unsupported,
                "fake agent operation unavailable",
            ))
        }
        fn runner_status(&self, _project_id: &str, _actor: &str) -> Result<JsonValue, WeftonError> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err(fake_error(
                ErrorCode::Unsupported,
                "fake agent operation unavailable",
            ))
        }
        fn active_worktree_count(&self, _project_id: &str) -> Result<usize, WeftonError> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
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
        fx_with_state(leader, members, FakeState::default())
    }

    #[allow(dead_code)]
    pub fn fx_with_failure_files() -> Fx {
        fx_with_state(
            Some(LEAD_ID),
            &[LEAD_ID, WORKER_ID, WORKER2_ID, "other-1"],
            FakeState {
                failure_fs: Some(super::failure_fs::FakeFs {
                    model: super::failure_fs::new_model(),
                }),
                ..FakeState::default()
            },
        )
    }

    #[allow(dead_code)]
    pub fn p33_actions(fx: &Fx) -> Vec<String> {
        fx.state
            .store
            .delivery_audits
            .lock()
            .unwrap()
            .iter()
            .map(|event| {
                let JsonValue::Object(fields) = event else {
                    panic!("expected audit object")
                };
                let Some(JsonValue::String(action)) = fields.get("action") else {
                    panic!("expected audit action")
                };
                action.clone()
            })
            .collect()
    }

    #[allow(dead_code)]
    pub fn delivery_fault(fx: &Fx, fault: DeliveryFault) {
        *fx.state.store.delivery_fault.lock().unwrap() = Some(fault);
    }

    fn fx_with_state(leader: Option<&str>, members: &[&str], state: FakeState) -> Fx {
        let state = Arc::new(state);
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

    pub fn sender(fx: &Fx) -> wefton_messages::msg_send::MessageSender {
        wefton_messages::msg_send::message_sender(
            fx.state.clone(),
            fx.agents.clone(),
            fx.tasks.clone(),
            fx.clock.clone(),
        )
    }
    pub struct Tokens;
    impl wefton_feature_ports::usage_reading::TokenSource for Tokens {
        fn snapshot(
            &self,
            project: &str,
        ) -> Result<wefton_contracts::usage_records::TokenSnapshot, WeftonError> {
            Ok(wefton_contracts::usage_records::TokenSnapshot {
                project_id: project.into(),
                contributions: vec![],
                earliest_retained_cursor: None,
                current_cursor: None,
                coverage: wefton_contracts::usage_records::TokenIntervalCoverage::Complete,
                reasons: vec![],
                observed_at_utc: std::time::UNIX_EPOCH,
            })
        }
    }
    pub fn query(fx: &Fx) -> wefton_messages::msg_query::MessageQuery {
        wefton_messages::msg_query::message_query(
            fx.state.clone(),
            fx.agents.clone(),
            Arc::new(Tokens),
        )
    }
    pub fn facade(fx: &Fx) -> wefton_messages::message_service::MessageServiceFacade {
        let q = query(fx);
        let waiter = wefton_messages::wait_events::event_waiter(
            fx.state.clone(),
            fx.agents.clone(),
            query(fx),
            fx.clock.clone(),
        );
        let settle = wefton_messages::tasks_messages::recovery_settlement::production_settlement(
            fx.state.clone(),
            fx.clock.clone(),
        );
        wefton_messages::message_service::message_service_facade(
            sender(fx),
            q,
            fx.tasks.clone(),
            waiter,
            settle,
            fx.agents.clone(),
        )
    }

    pub struct TokensWithTime {
        pub task_id: String,
    }

    impl wefton_feature_ports::usage_reading::TokenSource for TokensWithTime {
        fn snapshot(
            &self,
            project: &str,
        ) -> Result<wefton_contracts::usage_records::TokenSnapshot, WeftonError> {
            let event_at = std::time::SystemTime::UNIX_EPOCH
                .checked_add(std::time::Duration::from_millis(1_760_000_000_000))
                .expect("test clock value is representable");
            Ok(wefton_contracts::usage_records::TokenSnapshot {
                project_id: project.into(),
                contributions: vec![wefton_contracts::usage_records::TokenContribution {
                    project_id: project.into(),
                    contribution_id: "contrib-1".into(),
                    turn_id: "turn-1".into(),
                    cursor: wefton_contracts::usage_records::TokenCursor {
                        source_identity: "fake-source".into(),
                        sequence: 1,
                    },
                    runtime_id: "runtime-1".into(),
                    agent_id: WORKER_ID.into(),
                    task_id: Some(self.task_id.clone()),
                    model_id: Some("model-1".into()),
                    event_at,
                    committed_at: event_at,
                    counters: wefton_contracts::usage_records::TokenCounters {
                        input_count: Some(10),
                        output_count: Some(20),
                        cache_read_count: Some(0),
                        cache_write_count: Some(0),
                        total_count: Some(30),
                    },
                    reported_total: Some(30),
                    completeness: wefton_contracts::usage_records::TokenCompleteness {
                        total_unknown: false,
                        components_complete: true,
                        coverage_reasons: vec![],
                        other_reasons: vec![],
                        cache_schema: None,
                    },
                }],
                earliest_retained_cursor: None,
                current_cursor: None,
                coverage: wefton_contracts::usage_records::TokenIntervalCoverage::Complete,
                reasons: vec![],
                observed_at_utc: std::time::UNIX_EPOCH,
            })
        }
    }

    pub fn facade_with_tokens(
        fx: &Fx,
        task_id: &str,
    ) -> wefton_messages::message_service::MessageServiceFacade {
        let q = wefton_messages::msg_query::message_query(
            fx.state.clone(),
            fx.agents.clone(),
            Arc::new(TokensWithTime {
                task_id: task_id.to_string(),
            }),
        );
        let waiter = wefton_messages::wait_events::event_waiter(
            fx.state.clone(),
            fx.agents.clone(),
            q.clone(),
            fx.clock.clone(),
        );
        let settle = wefton_messages::tasks_messages::recovery_settlement::production_settlement(
            fx.state.clone(),
            fx.clock.clone(),
        );
        wefton_messages::message_service::message_service_facade(
            sender(fx),
            q,
            fx.tasks.clone(),
            waiter,
            settle,
            fx.agents.clone(),
        )
    }
    pub fn agent(fx: &Fx, id: &str) {
        let mut fields = BTreeMap::new();
        fields.insert(
            "projectId".to_string(),
            JsonValue::String(PROJECT.to_string()),
        );
        fx.state
            .store()
            .insert(
                "agents",
                &InsertRecord {
                    id: id.into(),
                    fields,
                },
            )
            .unwrap();
    }
    pub fn state(fx: &Fx) -> Arc<dyn StatePorts> {
        fx.state.clone()
    }
    pub fn snapshot(fx: &Fx) -> BTreeMap<(String, String), StoredRecord> {
        fx.state.store.records.lock().unwrap().clone()
    }
    pub fn operations(fx: &Fx) -> usize {
        fx.state.store.operations.lock().unwrap().len()
    }
    pub fn agent_calls(fx: &Fx) -> usize {
        fx.agents.calls.load(std::sync::atomic::Ordering::SeqCst)
    }
    pub fn records(fx: &Fx, collection: &str) -> Vec<StoredRecord> {
        fx.state.store().list(collection, &|_| true).unwrap()
    }
}

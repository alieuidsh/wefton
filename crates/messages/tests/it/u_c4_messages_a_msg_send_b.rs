use wefton_foundation::core_error::{ErrorCode, JsonValue};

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
        fail_task_update: std::sync::atomic::AtomicBool,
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
            if collection == "tasks"
                && self
                    .fail_task_update
                    .swap(false, std::sync::atomic::Ordering::SeqCst)
            {
                return Err(fake_error(
                    ErrorCode::Unsupported,
                    "task update unavailable",
                ));
            }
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
        fn get_agent(&self, _agent_id: &str) -> Result<JsonValue, WeftonError> {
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

    pub fn fail_next_task_update(fx: &Fx) {
        fx.state
            .store
            .fail_task_update
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn transfer_task(fx: &Fx, task: &str) {
        fx.state
            .store()
            .update("tasks", task, None, &mut |record| {
                record
                    .fields
                    .insert("assignee".into(), JsonValue::String(WORKER2_ID.into()));
                record.fields.insert(
                    "ownerEpoch".into(),
                    JsonValue::Number(JsonNumber::Unsigned(1)),
                );
                Ok(Some(record.clone()))
            })
            .unwrap();
    }

    pub fn records(fx: &Fx) -> BTreeMap<(String, String), StoredRecord> {
        fx.state.store.records.lock().unwrap().clone()
    }

    pub fn age_message(fx: &Fx, id: &str, offset: u64) {
        assert_eq!(offset, 604_800_001);
        fx.state
            .store()
            .update("messages", id, None, &mut |record| {
                record.fields.insert(
                    "queued_at".to_string(),
                    JsonValue::String("2025-10-02T08:53:19.999Z".to_string()),
                );
                Ok(Some(record.clone()))
            })
            .unwrap();
    }

    pub fn duplicate_message(fx: &Fx, id: &str) {
        let mut record = fx.state.store().get("messages", id).unwrap().unwrap();
        record.fields.insert(
            "seq".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(6)),
        );
        fx.state
            .store()
            .insert(
                "messages",
                &InsertRecord {
                    id: "msg-second".to_string(),
                    fields: record.fields,
                },
            )
            .unwrap();
    }

    pub fn task_update_locked(fx: &Fx, id: &str) -> bool {
        fx.state
            .store
            .operations
            .lock()
            .unwrap()
            .iter()
            .any(|(op, held)| op == &format!("update:{id}") && *held)
    }

    pub fn stored(fx: &Fx, collection: &str, id: &str) -> StoredRecord {
        fx.state.store().get(collection, id).unwrap().unwrap()
    }

    pub fn insert_count(fx: &Fx) -> usize {
        fx.state
            .store
            .operations
            .lock()
            .unwrap()
            .iter()
            .filter(|(op, _)| op.starts_with("insert:"))
            .count()
    }

    pub fn archive_terminal_message(fx: &Fx, id: &str) {
        let store = fx.state.store();
        store
            .update("messages", id, None, &mut |record| {
                record.fields.insert(
                    "delivery_state".into(),
                    JsonValue::String("ACKNOWLEDGED".into()),
                );
                Ok(Some(record.clone()))
            })
            .unwrap();
        shift_clock(fx, 48 * 60 * 60 * 1000);
        let moved = store
            .archive_and_prune(
                "messages",
                "messages-archive",
                &|record| record.id == id,
                &mut |record| {
                    Ok(InsertRecord {
                        id: record.id.clone(),
                        fields: record.fields.clone(),
                    })
                },
            )
            .unwrap();
        assert_eq!(moved.value, [id.to_string()]);
        assert_eq!(message_count(fx), 0);
    }

    pub fn shift_clock(fx: &Fx, millis: u64) {
        fx.clock
            .millis
            .fetch_add(millis, std::sync::atomic::Ordering::SeqCst);
    }
    pub fn rewind_clock(fx: &Fx, millis: u64) {
        fx.clock
            .millis
            .fetch_sub(millis, std::sync::atomic::Ordering::SeqCst);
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

fn assignment(id: &str) -> wefton_messages::msg_send::SendRequest {
    let mut input = request();
    input.from = fixtures::LEAD_ID.to_string();
    input.actor = fixtures::HUMAN.to_string();
    input.message_type = wefton_contracts::proto_vocab::MessageType::TaskAssign;
    input.task_id = Some(id.to_string());
    input
}

#[test]
fn audit_failure_leaves_task_assigned_and_message_queued() {
    let fx = fixtures::fx();
    fixtures::raw_task(&fx, "task-1", "REPORTED", None, &[]);
    fixtures::fail_audit(&fx);
    let error =
        wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &assignment("task-1"))
            .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(
        error.message == "audit unavailable",
        "message value matches"
    );
    assert_eq!(
        wefton_messages::task_lifecycle::get_task(&fx.tasks, "task-1")
            .unwrap()
            .state,
        wefton_contracts::proto_vocab::TaskState::Assigned
    );
    assert_eq!(fixtures::message_count(&fx), 1);
}

#[test]
fn queued_assignment_replay_after_transfer_is_fenced_without_changes() {
    use wefton_messages::msg_send::send_message;
    let fx = fixtures::fx();
    fixtures::raw_task(&fx, "task-1", "REPORTED", None, &[]);
    let sender = fixtures::sender(&fx);
    let request = assignment("task-1");
    fixtures::fail_next_task_update(&fx);
    assert!(send_message(&sender, &request).is_err());
    fixtures::transfer_task(&fx, "task-1");
    let before = fixtures::records(&fx);
    let audits = fixtures::audit_events(&fx).len();
    let error = send_message(&sender, &request).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("task_owner_fenced".into()))
    );
    assert_eq!(fixtures::records(&fx), before);
    assert_eq!(fixtures::audit_events(&fx).len(), audits);
}

#[test]
fn queued_assignment_replay_repairs_failed_task_update() {
    use wefton_contracts::proto_vocab::TaskState;
    use wefton_messages::msg_send::send_message;
    use wefton_messages::task_lifecycle::get_task;

    let fx = fixtures::fx();
    fixtures::raw_task(&fx, "task-1", "REPORTED", None, &[]);
    let sender = fixtures::sender(&fx);
    let request = assignment("task-1");
    fixtures::fail_next_task_update(&fx);

    let error = send_message(&sender, &request).unwrap_err();
    assert_eq!(error.message, "task update unavailable");
    assert_eq!(
        get_task(&fx.tasks, "task-1").unwrap().state,
        TaskState::Reported
    );
    assert_eq!(fixtures::message_count(&fx), 1);

    let replay = send_message(&sender, &request).unwrap();
    let task = get_task(&fx.tasks, "task-1").unwrap();
    assert_eq!(task.state, TaskState::Assigned);
    assert!(!task.blocked);
    assert_eq!(replay.record.seq, 1);
    assert_eq!(fixtures::message_count(&fx), 1);
    assert_eq!(fixtures::audit_events(&fx).len(), 1);
    assert_eq!(
        send_message(&sender, &request).unwrap().record.id,
        replay.record.id
    );
}

#[test]
fn x_msg_empty_task_id() {
    let fx = fixtures::fx();
    let mut input = request();
    input.task_id = Some(String::new());
    let error =
        wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &input).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(
        error.message == "taskId must be a non-empty string",
        "message value matches"
    );
}

#[test]
fn explicit_id_with_used_key_refuses_a_different_id() {
    use wefton_messages::msg_send::send_message_with_id;

    let fx = fixtures::fx();
    let sender = fixtures::sender(&fx);
    let request = request();
    send_message_with_id(&sender, &request, "message-one").unwrap();

    let error = send_message_with_id(&sender, &request, "message-two").unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(fixtures::message_count(&fx), 1);
}

#[test]
fn x_msg_empty_actor() {
    for actor in ["", "   "] {
        let fx = fixtures::fx();
        let mut input = request();
        input.actor = actor.to_string();
        let error =
            wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &input).unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert!(
            error.message
                == "an agent may send only as itself with reason message_sender_actor_mismatch",
            "message value matches"
        );
    }
}

#[test]
fn x_msg_empty_body() {
    let fx = fixtures::fx();
    let result =
        wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &request()).unwrap();
    assert!(result.record.envelope.body.is_empty());
}

#[test]
fn x_msg_body_values() {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    let fx = fixtures::fx();
    let mut input = request();
    input.body.insert(
        "zero".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(0)),
    );
    input.body.insert(
        "extra".to_string(),
        JsonValue::Number(JsonNumber::Signed(-1)),
    );
    let result = wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &input).unwrap();
    assert!(result.record.envelope.body == input.body);
}

#[test]
fn x_msg_unicode_from() {
    let fx = fixtures::fx_custom(
        Some(fixtures::LEAD_ID),
        &[fixtures::LEAD_ID, fixtures::WORKER_ID, "天"],
    );
    let mut input = request();
    input.actor = "human:alice".to_string();
    input.from = "天".to_string();
    let error =
        wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &input).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(
        error.message == "invalid message envelope",
        "envelope refusal"
    );
    assert!(
        matches!(error.details.get("problems"), Some(wefton_foundation::core_error::JsonValue::Array(problems)) if problems.iter().any(|value| matches!(value, wefton_foundation::core_error::JsonValue::String(text) if text == "from must match /^[A-Za-z0-9._:-]{1,128}$/"))),
        "sender id validation reason"
    );
    assert_eq!(fixtures::message_count(&fx), 0);
    assert_eq!(fixtures::insert_count(&fx), 0);
}

#[test]
fn x_replay_same() {
    let fx = fixtures::fx();
    let sender = fixtures::sender(&fx);
    let first = wefton_messages::msg_send::send_message(&sender, &request()).unwrap();
    fixtures::shift_clock(&fx, 1_000);
    let second = wefton_messages::msg_send::send_message(&sender, &request()).unwrap();
    assert!(
        first.record == second.record,
        "replay returns the stored record"
    );
    assert_eq!(fixtures::message_count(&fx), 1);
}

#[test]
fn archived_message_replays_within_idempotency_window() {
    use wefton_contracts::proto_vocab::DeliveryState;
    use wefton_messages::msg_send::send_message;

    let fx = fixtures::fx();
    let sender = fixtures::sender(&fx);
    let request = request();
    let first = send_message(&sender, &request).unwrap();
    fixtures::archive_terminal_message(&fx, &first.record.id);

    let replay = send_message(&sender, &request).unwrap();
    assert_eq!(replay.record.id, first.record.id);
    assert_eq!(replay.record.seq, first.record.seq);
    assert_eq!(replay.record.delivery_state, DeliveryState::Acknowledged);
    assert_eq!(fixtures::message_count(&fx), 0);
}

#[test]
fn x_find_ok() {
    let fx = fixtures::fx();
    let sender = fixtures::sender(&fx);
    let first = wefton_messages::msg_send::send_message(&sender, &request()).unwrap();
    let found =
        wefton_messages::msg_send::find_message_by_key(&sender, fixtures::PROJECT, "key-one")
            .unwrap()
            .unwrap();
    assert_eq!(first.record.id, found.id);
}

#[test]
fn x_find_empty() {
    let fx = fixtures::fx();
    let sender = fixtures::sender(&fx);
    assert!(
        wefton_messages::msg_send::find_message_by_key(&sender, fixtures::PROJECT, "key-one")
            .unwrap()
            .is_none()
    );
    wefton_messages::msg_send::send_message(&sender, &request()).unwrap();
    for text in ["", "   ", "unknown", "天"] {
        assert!(
            wefton_messages::msg_send::find_message_by_key(&sender, text, "key-one")
                .unwrap()
                .is_none()
        );
        assert!(
            wefton_messages::msg_send::find_message_by_key(&sender, fixtures::PROJECT, text)
                .unwrap()
                .is_none()
        );
    }
}

#[test]
fn reopen_cas_then_audit_success() {
    let fx = fixtures::fx();
    fixtures::raw_task(&fx, "task-1", "REPORTED", None, &[]);
    let result =
        wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &assignment("task-1"))
            .unwrap();
    assert_eq!(fixtures::message_count(&fx), 1);
    assert_eq!(
        wefton_messages::task_lifecycle::get_task(&fx.tasks, "task-1")
            .unwrap()
            .state,
        wefton_contracts::proto_vocab::TaskState::Assigned
    );
    assert_eq!(fixtures::audit_events(&fx).len(), 1);
    assert!(fixtures::task_update_locked(&fx, "task-1"));
    assert_eq!(result.record.envelope.task_id.as_deref(), Some("task-1"));
}

#[test]
fn reopen_assigned_no_event() {
    let fx = fixtures::fx();
    fixtures::raw_task(&fx, "task-1", "ASSIGNED", None, &[]);
    wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &assignment("task-1")).unwrap();
    assert_eq!(fixtures::message_count(&fx), 1);
    assert!(fixtures::audit_events(&fx).is_empty());
}

#[test]
fn model_claim_assigns_no_task() {
    let fx = fixtures::fx();
    fixtures::raw_task(&fx, "task-1", "ASSIGNED", None, &[]);
    let mut input = assignment("task-1");
    input.actor = "model:atlas".to_string();
    assert!(wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &input).is_err());
    assert_eq!(fixtures::message_count(&fx), 0);
}

#[test]
fn unknown_sender_is_refused_before_write() {
    let fx = fixtures::fx();
    let mut input = request();
    input.from = "agent:unknown".to_string();
    let error =
        wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &input).unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert!(
        error.message
            == "an agent may send only as itself with reason message_sender_actor_mismatch",
        "message value matches"
    );
    assert_eq!(fixtures::message_count(&fx), 0);
}

fn window_case(age: u64, found: bool) -> bool {
    let fx = fixtures::fx();
    let sender = fixtures::sender(&fx);
    let first = wefton_messages::msg_send::send_message(&sender, &request()).unwrap();
    fixtures::shift_clock(&fx, age);
    let found_record =
        wefton_messages::msg_send::find_message_by_key(&sender, fixtures::PROJECT, "key-one")
            .unwrap();
    let second = wefton_messages::msg_send::send_message(&sender, &request()).unwrap();
    found_record.is_some() == found
        && (first.record.id == second.record.id) == found
        && fixtures::message_count(&fx) == if found { 1 } else { 2 }
}

#[test]
fn x_replay_within_window() {
    assert!(window_case(604_799_999, true));
}

#[test]
fn x_window_bound() {
    assert!(window_case(604_800_000, true));
}

#[test]
fn x_window_above() {
    assert!(window_case(604_800_001, false));
}

#[test]
fn x_window_future() {
    let fx = fixtures::fx();
    let sender = fixtures::sender(&fx);
    let first = wefton_messages::msg_send::send_message(&sender, &request()).unwrap();
    fixtures::rewind_clock(&fx, 1);
    let found =
        wefton_messages::msg_send::find_message_by_key(&sender, fixtures::PROJECT, "key-one")
            .unwrap()
            .unwrap();
    let second = wefton_messages::msg_send::send_message(&sender, &request()).unwrap();
    assert_eq!(first.record.id, found.id);
    assert_eq!(first.record.id, second.record.id);
    assert_eq!(fixtures::message_count(&fx), 1);
}

#[test]
fn x_find_dup() {
    let fx = fixtures::fx();
    let sender = fixtures::sender(&fx);
    let first = wefton_messages::msg_send::send_message(&sender, &request()).unwrap();
    fixtures::duplicate_message(&fx, &first.record.id);
    fixtures::age_message(&fx, "msg-second", 604_800_001);
    let found =
        wefton_messages::msg_send::find_message_by_key(&sender, fixtures::PROJECT, "key-one")
            .unwrap()
            .unwrap();
    assert_eq!(found.id, first.record.id);
    assert_eq!(found.seq, 1);
    let replay = wefton_messages::msg_send::send_message(&sender, &request()).unwrap();
    assert_eq!(replay.record.id, first.record.id);
    assert_eq!(fixtures::message_count(&fx), 2);
}

fn reopen_record(
    sender: &wefton_messages::msg_send::MessageSender,
) -> wefton_messages::msg_send::MessageRecord {
    wefton_messages::msg_send::send_message(sender, &request())
        .unwrap()
        .record
}

#[test]
fn x_reopen_empty_task_id() {
    for id in ["", "   "] {
        let fx = fixtures::fx();
        let sender = fixtures::sender(&fx);
        let mut record = reopen_record(&sender);
        record.envelope.message_type = wefton_contracts::proto_vocab::MessageType::TaskAssign;
        record.envelope.task_id = Some(id.to_string());
        let error =
            wefton_messages::msg_send::reopen_on_task_assign(&sender, &record, fixtures::HUMAN)
                .unwrap_err();
        assert_eq!(error.code, ErrorCode::NotFound);
        assert!(error.message == "task not found", "message value matches");
    }
}

#[test]
fn x_reopen_no_task() {
    let fx = fixtures::fx();
    let sender = fixtures::sender(&fx);
    let mut record = reopen_record(&sender);
    record.envelope.message_type = wefton_contracts::proto_vocab::MessageType::TaskAssign;
    assert!(
        wefton_messages::msg_send::reopen_on_task_assign(&sender, &record, fixtures::HUMAN)
            .unwrap()
            .is_none()
    );
    record.envelope.message_type = wefton_contracts::proto_vocab::MessageType::Info;
    record.envelope.task_id = Some("task-1".to_string());
    assert!(
        wefton_messages::msg_send::reopen_on_task_assign(&sender, &record, fixtures::HUMAN)
            .unwrap()
            .is_none()
    );
}

#[test]
fn x_reopen_unknown_task() {
    for id in ["missing", "天"] {
        let fx = fixtures::fx();
        let sender = fixtures::sender(&fx);
        let mut record = reopen_record(&sender);
        record.envelope.message_type = wefton_contracts::proto_vocab::MessageType::TaskAssign;
        record.envelope.task_id = Some(id.to_string());
        let error =
            wefton_messages::msg_send::reopen_on_task_assign(&sender, &record, fixtures::HUMAN)
                .unwrap_err();
        assert_eq!(error.code, ErrorCode::NotFound);
        assert!(error.message == "task not found", "message value matches");
    }
}

#[test]
fn x_reopen_bad_actor() {
    for actor in ["", "   "] {
        let fx = fixtures::fx();
        let sender = fixtures::sender(&fx);
        let record = reopen_record(&sender);
        let error =
            wefton_messages::msg_send::reopen_on_task_assign(&sender, &record, actor).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert!(
            error.message == "actor must be a non-empty string",
            "message value matches"
        );
    }
}

#[test]
fn x_reopen_repeat() {
    let fx = fixtures::fx();
    fixtures::raw_task(&fx, "task-1", "REPORTED", None, &[]);
    let sender = fixtures::sender(&fx);
    let result = wefton_messages::msg_send::send_message(&sender, &assignment("task-1")).unwrap();
    let reopened =
        wefton_messages::msg_send::reopen_on_task_assign(&sender, &result.record, fixtures::HUMAN)
            .unwrap()
            .unwrap();
    assert_eq!(
        reopened.state,
        wefton_contracts::proto_vocab::TaskState::Assigned
    );
    assert!(!reopened.blocked);
    assert_eq!(fixtures::audit_events(&fx).len(), 1);
}

#[test]
fn unknown_actor_is_refused_before_write() {
    let fx = fixtures::fx();
    let mut input = request();
    input.actor = "robot:unknown".to_string();
    let error =
        wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &input).unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert!(
        error.message
            == "an agent may send only as itself with reason message_sender_actor_mismatch",
        "message value matches"
    );
    assert_eq!(fixtures::message_count(&fx), 0);
}

#[test]
fn e36_reopen_task_timestamp() {
    let fx = fixtures::fx();
    fixtures::raw_task(&fx, "task-1", "REPORTED", None, &[]);
    let sender = fixtures::sender(&fx);
    let stored = fixtures::stored(&fx, "tasks", "task-1");
    assert_eq!(
        stored.fields.get("createdAt"),
        Some(&JsonValue::String("1970-01-01T00:00:01.000Z".into()))
    );
    assert_eq!(
        stored.fields.get("updatedAt"),
        Some(&JsonValue::String("1970-01-01T00:00:01.000Z".into()))
    );
    let stored = fixtures::stored(&fx, "tasks", "task-1");
    assert_eq!(
        stored.fields.get("state"),
        Some(&JsonValue::String("REPORTED".into()))
    );
    let mut record = reopen_record(&sender);
    record.envelope.message_type = wefton_contracts::proto_vocab::MessageType::TaskAssign;
    record.envelope.task_id = Some("task-1".to_string());
    fixtures::shift_clock(&fx, 1);
    let reopened =
        wefton_messages::msg_send::reopen_on_task_assign(&sender, &record, fixtures::HUMAN)
            .unwrap()
            .unwrap();
    assert_eq!(
        reopened.state,
        wefton_contracts::proto_vocab::TaskState::Assigned
    );
    let stored = fixtures::stored(&fx, "tasks", "task-1");
    assert_eq!(
        stored.fields.get("state"),
        Some(&JsonValue::String("ASSIGNED".into()))
    );
    assert_eq!(
        stored.fields.get("updatedAt"),
        Some(&JsonValue::String("2025-10-09T08:53:20.001Z".into()))
    );
    assert_eq!(
        stored.fields.get("createdAt"),
        Some(&JsonValue::String("1970-01-01T00:00:01.000Z".into()))
    );
}

#[test]
fn e36_reopen_task_clock_out_of_range() {
    let fx = fixtures::fx();
    fixtures::raw_task(&fx, "task-1", "REPORTED", None, &[]);
    let sender = fixtures::sender(&fx);
    let mut record = reopen_record(&sender);
    record.envelope.message_type = wefton_contracts::proto_vocab::MessageType::TaskAssign;
    record.envelope.task_id = Some("task-1".to_string());
    let before_state = fixtures::stored(&fx, "tasks", "task-1")
        .fields
        .get("state")
        .cloned();
    let before_updated = fixtures::stored(&fx, "tasks", "task-1")
        .fields
        .get("updatedAt")
        .cloned();
    let before_version = fixtures::stored(&fx, "tasks", "task-1").version;
    fixtures::shift_clock(&fx, 253_402_300_800_000 - 1_760_000_000_000);
    let err = wefton_messages::msg_send::reopen_on_task_assign(&sender, &record, fixtures::HUMAN)
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(err.message == "clock time is out of range", "msg");
    let after = fixtures::stored(&fx, "tasks", "task-1");
    assert_eq!(after.fields.get("state"), before_state.as_ref());
    assert_eq!(after.fields.get("updatedAt"), before_updated.as_ref());
    assert_eq!(after.version, before_version);
}

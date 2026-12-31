use wefton_foundation::core_error::ErrorCode;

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
            while self
                .lock_active
                .compare_exchange(
                    false,
                    true,
                    std::sync::atomic::Ordering::SeqCst,
                    std::sync::atomic::Ordering::SeqCst,
                )
                .is_err()
            {
                std::thread::yield_now();
            }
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

    pub fn foreign_task(fx: &Fx, id: &str) {
        fx.state
            .store()
            .update("tasks", id, None, &mut |record| {
                record.fields.insert(
                    "projectId".to_string(),
                    JsonValue::String("foreign".to_string()),
                );
                Ok(Some(record.clone()))
            })
            .unwrap();
    }
    pub fn block_task(fx: &Fx, id: &str) {
        fx.state
            .store()
            .update("tasks", id, None, &mut |record| {
                record
                    .fields
                    .insert("blocked".to_string(), JsonValue::Bool(true));
                Ok(Some(record.clone()))
            })
            .unwrap();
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

    pub fn corrupt_time(fx: &Fx, id: &str, remove: bool) {
        fx.state
            .store()
            .update("messages", id, None, &mut |record| {
                if remove {
                    record.fields.remove("queued_at");
                } else {
                    record
                        .fields
                        .insert("queued_at".to_string(), JsonValue::Null);
                }
                Ok(Some(record.clone()))
            })
            .unwrap();
    }

    /// The store behind this fixture, shared by threads taking sequences
    /// for one project.
    pub fn shared_store(fx: &Fx) -> &dyn wefton_state_ports::store::StorePort {
        fx.state.store()
    }

    /// Reserve a sequence and tell whether every read of the messages and of
    /// the counter happened under the project lock.
    pub fn reserve_under_lock(fx: &Fx) -> (u64, bool) {
        fx.state.store.operations.lock().unwrap().clear();
        let seq =
            wefton_messages::msg_send::reserve_sequence(fx.state.store(), "proj-lock").unwrap();
        let operations = fx.state.store.operations.lock().unwrap();
        let held = operations.iter().any(|(op, _)| op == "list:messages")
            && operations.iter().all(|(_, held)| *held);
        (seq, held)
    }

    pub fn message_count(fx: &Fx) -> usize {
        fx.state.store().list("messages", &|_| true).unwrap().len()
    }

    pub fn message_fields(fx: &Fx, id: &str) -> BTreeMap<String, JsonValue> {
        fx.state
            .store()
            .get("messages", id)
            .unwrap()
            .unwrap()
            .fields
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
fn unknown_self_fails_before_write() {
    let fx = fixtures::fx();
    let mut input = request();
    input.from = "missing".to_string();
    input.actor = "agent:missing".to_string();
    let error =
        wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &input).unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(fixtures::message_count(&fx), 0);
}

#[test]
fn human_unknown_sender_fails_before_write() {
    let fx = fixtures::fx();
    let mut input = request();
    input.from = "missing".to_string();
    input.actor = fixtures::HUMAN.to_string();
    let error =
        wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &input).unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(fixtures::message_count(&fx), 0);
}

#[test]
fn foreign_recipient_fails_before_write() {
    let fx = fixtures::fx();
    let mut input = request();
    input.to = "missing".to_string();
    let error =
        wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &input).unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(fixtures::message_count(&fx), 0);
}

#[test]
fn info_foreign_task_fails_before_write() {
    let fx = fixtures::fx();
    fixtures::raw_task(&fx, "task-1", "READY", None, &[]);
    fixtures::foreign_task(&fx, "task-1");
    let mut input = request();
    input.task_id = Some("task-1".to_string());
    let error =
        wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &input).unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(fixtures::message_count(&fx), 0);
}

#[test]
fn raw_agent_id_sends_as_self() {
    let fx = fixtures::fx();
    let result =
        wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &request()).unwrap();
    assert!(
        result.record.envelope.from == fixtures::WORKER_ID,
        "sender id retained"
    );
    assert_eq!(fixtures::message_count(&fx), 1);
}

#[test]
fn malformed_key_is_rejected_before_queue() {
    let fx = fixtures::fx();
    let mut input = request();
    input.idempotency_key = "bad key".to_string();
    let error =
        wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &input).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(fixtures::message_count(&fx), 0);
}

#[test]
fn injected_clock_enables_replay_without_writing() {
    let fx = fixtures::fx();
    let sender = fixtures::sender(&fx);
    let first = wefton_messages::msg_send::send_message(&sender, &request()).unwrap();
    let second = wefton_messages::msg_send::send_message(&sender, &request()).unwrap();
    assert_eq!(first.record.id, second.record.id);
    assert_eq!(fixtures::message_count(&fx), 1);
}

#[test]
fn closed_task_refused_twice_before_queue() {
    let fx = fixtures::fx();
    fixtures::raw_task(&fx, "task-1", "DONE", None, &[]);
    let sender = fixtures::sender(&fx);
    for _ in 0..2 {
        let error =
            wefton_messages::msg_send::send_message(&sender, &assignment("task-1")).unwrap_err();
        assert_eq!(error.code, ErrorCode::Conflict);
    }
    assert_eq!(fixtures::message_count(&fx), 0);
}

#[test]
fn in_progress_assignment_unblocks_without_reopening() {
    let fx = fixtures::fx();
    fixtures::raw_task(&fx, "task-1", "IN_PROGRESS", None, &[]);
    fixtures::block_task(&fx, "task-1");
    wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &assignment("task-1")).unwrap();
    let task = wefton_messages::task_lifecycle::get_task(&fx.tasks, "task-1").unwrap();
    assert_eq!(
        task.state,
        wefton_contracts::proto_vocab::TaskState::InProgress
    );
    assert!(!task.blocked);
    assert!(fixtures::audit_events(&fx).is_empty());
}

#[test]
fn duplicate_lookup_returns_a_matching_record() {
    let fx = fixtures::fx();
    let sender = fixtures::sender(&fx);
    let first = wefton_messages::msg_send::send_message(&sender, &request()).unwrap();
    fixtures::duplicate_message(&fx, &first.record.id);
    let found =
        wefton_messages::msg_send::find_message_by_key(&sender, fixtures::PROJECT, "key-one")
            .unwrap()
            .unwrap();
    assert!(
        found.id == "msg-second" || found.id == first.record.id,
        "one stored duplicate is found"
    );
    assert_eq!(fixtures::message_count(&fx), 2);
}

#[test]
fn generated_thread_and_correlation_follow_message_id() {
    let fx = fixtures::fx();
    let result =
        wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &request()).unwrap();
    let envelope = result.record.envelope;
    assert!(
        envelope.thread_id.as_deref() == Some(envelope.message_id.as_str()),
        "thread id default"
    );
    assert!(
        envelope.correlation_id.as_deref() == Some(envelope.message_id.as_str()),
        "correlation id default"
    );
}

#[test]
fn concurrent_same_key_never_queues_twice() {
    let fx = fixtures::fx();
    let sender = fixtures::sender(&fx);
    let (first, second) = std::thread::scope(|scope| {
        let one = scope.spawn(|| wefton_messages::msg_send::send_message(&sender, &request()));
        let two = scope.spawn(|| wefton_messages::msg_send::send_message(&sender, &request()));
        (one.join().unwrap(), two.join().unwrap())
    });
    let first = first.unwrap();
    let second = second.unwrap();
    assert_eq!(first.record.id, second.record.id);
    assert_eq!(fixtures::message_count(&fx), 1);
}

#[test]
fn x_send_non_ascii_from() {
    let fx = fixtures::fx_custom(
        Some(fixtures::LEAD_ID),
        &[fixtures::LEAD_ID, fixtures::WORKER_ID, "天"],
    );
    let mut input = request();
    input.from = "天".to_string();
    input.actor = "agent:天".to_string();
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
fn x_msg_unicode_control() {
    let fx = fixtures::fx_custom(
        Some(fixtures::LEAD_ID),
        &[fixtures::LEAD_ID, fixtures::WORKER_ID, "天"],
    );
    let mut input = request();
    input.actor = "human:alice".to_string();
    let result = wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &input).unwrap();
    assert!(
        result.record.envelope.from == fixtures::WORKER_ID,
        "sender id retained"
    );
    assert_eq!(fixtures::message_count(&fx), 1);
}

#[test]
fn x_reopen_empty_body() {
    let fx = fixtures::fx();
    fixtures::raw_task(&fx, "task-1", "REPORTED", None, &[]);
    let result =
        wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &assignment("task-1"))
            .unwrap();
    assert!(result.record.envelope.body.is_empty());
    assert_eq!(
        wefton_messages::task_lifecycle::get_task(&fx.tasks, "task-1")
            .unwrap()
            .state,
        wefton_contracts::proto_vocab::TaskState::Assigned
    );
}

#[test]
fn missing_or_invalid_queue_time_is_integrity_failure() {
    for remove in [false, true] {
        let fx = fixtures::fx();
        let sender = fixtures::sender(&fx);
        let first = wefton_messages::msg_send::send_message(&sender, &request()).unwrap();
        fixtures::corrupt_time(&fx, &first.record.id, remove);
        let error =
            wefton_messages::msg_send::find_message_by_key(&sender, fixtures::PROJECT, "key-one")
                .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(fixtures::message_count(&fx), 1);
    }
}

#[test]
fn x_reopen_ok() {
    let fx = fixtures::fx();
    fixtures::raw_task(&fx, "task-1", "REPORTED", None, &[]);
    wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &assignment("task-1")).unwrap();
    let task = wefton_messages::task_lifecycle::get_task(&fx.tasks, "task-1").unwrap();
    assert_eq!(
        task.state,
        wefton_contracts::proto_vocab::TaskState::Assigned
    );
    assert!(!task.blocked);
}

#[test]
fn x_reopen_actors() {
    for actor in ["robot:missing", "robot:天"] {
        let fx = fixtures::fx();
        fixtures::raw_task(&fx, "task-1", "REPORTED", None, &[]);
        let sender = fixtures::sender(&fx);
        let mut record = wefton_messages::msg_send::send_message(&sender, &request())
            .unwrap()
            .record;
        record.envelope.message_type = wefton_contracts::proto_vocab::MessageType::TaskAssign;
        record.envelope.task_id = Some("task-1".to_string());
        let error =
            wefton_messages::msg_send::reopen_on_task_assign(&sender, &record, actor).unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert!(
            error.message == "only a leader or human may assign a task",
            "message value matches"
        );
        assert_eq!(
            wefton_messages::task_lifecycle::get_task(&fx.tasks, "task-1")
                .unwrap()
                .state,
            wefton_contracts::proto_vocab::TaskState::Reported
        );
        assert!(fixtures::audit_events(&fx).is_empty());
    }
}

#[test]
fn queue_time_comes_from_injected_clock() {
    let fx = fixtures::fx();
    let result =
        wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &request()).unwrap();
    let expected = std::time::SystemTime::UNIX_EPOCH
        .checked_add(std::time::Duration::from_millis(1_760_000_000_000))
        .unwrap();
    assert_eq!(result.record.queued_at, expected);
}

#[test]
fn ms1_send_stores_js_message_record() {
    use std::collections::BTreeMap;
    use wefton_contracts::proto_vocab::{ContextPolicy, MessagePriority};
    use wefton_foundation::core_error::{JsonNumber, JsonValue};

    let fx = fixtures::fx();
    let sender = fixtures::sender(&fx);
    let mut input = request();
    input.priority = Some(MessagePriority::High);
    input.context_policy = Some(ContextPolicy::Continue);
    let sent = wefton_messages::msg_send::send_message(&sender, &input).expect("send");
    let id = sent.record.id.clone();
    let string = |value: &str| JsonValue::String(value.to_string());

    let golden = BTreeMap::from([
        ("schema_version".to_string(), string("1.0")),
        ("message_id".to_string(), string(&id)),
        ("project_id".to_string(), string(fixtures::PROJECT)),
        ("thread_id".to_string(), string(&id)),
        ("from".to_string(), string(fixtures::WORKER_ID)),
        ("to".to_string(), string(fixtures::LEAD_ID)),
        ("type".to_string(), string("INFO")),
        ("correlation_id".to_string(), string(&id)),
        ("idempotency_key".to_string(), string("key-one")),
        ("priority".to_string(), string("high")),
        ("response_required".to_string(), JsonValue::Bool(false)),
        ("body".to_string(), JsonValue::Object(BTreeMap::new())),
        ("contextPolicy".to_string(), string("continue")),
        (
            "seq".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(1)),
        ),
        ("delivery_state".to_string(), string("QUEUED")),
        ("queued_at".to_string(), string("2025-10-09T08:53:20.000Z")),
        ("outcome".to_string(), JsonValue::Null),
    ]);
    let fields = fixtures::message_fields(&fx, &id);
    assert!(fields == golden);
    let replay = wefton_messages::msg_send::send_message(&sender, &input).expect("replay");
    assert_eq!(replay.record.id, id);
    assert!(replay.record == sent.record);
    assert_eq!(fixtures::message_count(&fx), 1);
}

#[test]
fn ms1_rejects_malformed_stored_queued_at() {
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::StoredRecord;

    let fx = fixtures::fx();
    let sender = fixtures::sender(&fx);
    let sent = wefton_messages::msg_send::send_message(&sender, &request()).expect("send");
    let fields = fixtures::message_fields(&fx, &sent.record.id);
    for malformed in [
        "not-a-time",
        "2023-02-29T00:00:00.000Z",
        "2025-10-09T08:53:20Z",
    ] {
        let mut fields = fields.clone();
        fields.insert("queued_at".into(), JsonValue::String(malformed.into()));
        let record = StoredRecord {
            id: sent.record.id.clone(),
            version: 1,
            fields,
        };
        let Err(error) = wefton_messages::msg_send::message_from_record(&record) else {
            panic!("malformed queued_at was accepted");
        };
        assert_eq!(error.code, ErrorCode::InvalidInput);
    }
}

#[test]
fn a_notice_sequence_is_taken_under_the_project_lock() {
    // Without the lock two writers read the same highest number and both use it.
    let fx = fixtures::fx();
    let (first, held) = fixtures::reserve_under_lock(&fx);
    assert!(
        held,
        "the messages or the counter were read without the lock"
    );
    let (second, _) = fixtures::reserve_under_lock(&fx);
    assert_eq!(second, first + 1);
}

#[test]
fn two_notices_and_a_send_at_a_barrier_take_three_different_sequences() {
    let fx = fixtures::fx();
    let sender = fixtures::sender(&fx);
    let store = fixtures::shared_store(&fx);
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(3));
    let mut send = request();
    send.idempotency_key = "key-barrier-send".to_string();
    let mut seqs = std::thread::scope(|s| {
        let mut notices = Vec::new();
        for _ in 0..2 {
            let barrier = barrier.clone();
            notices.push(s.spawn(move || {
                barrier.wait();
                wefton_messages::msg_send::reserve_sequence(store, fixtures::PROJECT).unwrap()
            }));
        }
        barrier.wait();
        let sent = wefton_messages::msg_send::send_message(&sender, &send).unwrap();
        let mut seqs = vec![sent.record.seq];
        seqs.extend(notices.into_iter().map(|handle| handle.join().unwrap()));
        seqs
    });
    seqs.sort_unstable();
    assert_eq!(
        seqs,
        vec![1, 2, 3],
        "two notices and a send shared a number"
    );
}

fn answer() -> wefton_messages::msg_send::SendRequest {
    let mut input = request();
    input.from = fixtures::LEAD_ID.to_string();
    input.to = fixtures::WORKER_ID.to_string();
    input.actor = fixtures::HUMAN.to_string();
    input.idempotency_key = "key-answer".to_string();
    input
}

fn set_epoch(fx: &fixtures::Fx, id: &str, epoch: u64) {
    fixtures::shared_store(fx)
        .update("tasks", id, None, &mut |record| {
            record.fields.insert(
                "ownerEpoch".to_string(),
                wefton_foundation::core_error::JsonValue::Number(
                    wefton_foundation::core_error::JsonNumber::Unsigned(epoch),
                ),
            );
            Ok(Some(record.clone()))
        })
        .unwrap();
}

#[test]
fn info_answer_to_blocked_worker_binds_the_task() {
    let fx = fixtures::fx();
    fixtures::raw_task(&fx, "task-1", "ASSIGNED", Some(fixtures::WORKER_ID), &[]);
    fixtures::block_task(&fx, "task-1");
    set_epoch(&fx, "task-1", 3);
    let sent = wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &answer()).unwrap();
    let fields = fixtures::message_fields(&fx, &sent.record.id);
    assert_eq!(
        fields.get("task_id"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "task-1".to_string()
        )),
        "the answer binds the blocked task: {fields:?}"
    );
    assert_eq!(
        fields.get("ownerEpoch"),
        Some(&wefton_foundation::core_error::JsonValue::Number(
            wefton_foundation::core_error::JsonNumber::Unsigned(3)
        )),
        "the answer stamps the task epoch: {fields:?}"
    );
    let task = fixtures::shared_store(&fx)
        .get("tasks", "task-1")
        .unwrap()
        .unwrap();
    assert_eq!(
        task.fields.get("state"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "ASSIGNED".to_string()
        )),
        "binding answers but never reopens: {task:?}"
    );
}

#[test]
fn info_answer_with_two_blocked_tasks_names_the_question_it_answers() {
    // T3 goal-override of info_answer_with_two_blocked_tasks_binds_nothing:
    // an unbound answer to several open questions lands on the wrong task or
    // nowhere, so it is refused with the exact fix instead of sent unbound.
    let fx = fixtures::fx();
    fixtures::raw_task(&fx, "task-1", "ASSIGNED", Some(fixtures::WORKER_ID), &[]);
    fixtures::raw_task(&fx, "task-2", "ASSIGNED", Some(fixtures::WORKER_ID), &[]);
    fixtures::block_task(&fx, "task-1");
    fixtures::block_task(&fx, "task-2");
    let error = wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &answer())
        .expect_err("ambiguous answers are refused, never guessed");
    for needle in ["task-1", "task-2", "--task", "message send"] {
        assert!(
            error.message.contains(needle),
            "the refusal names the questions and the fix: {}",
            error.message
        );
    }
}

#[test]
fn info_send_with_task_binds_the_named_task() {
    let fx = fixtures::fx();
    fixtures::raw_task(&fx, "task-1", "IN_PROGRESS", Some(fixtures::WORKER_ID), &[]);
    set_epoch(&fx, "task-1", 2);
    let mut input = answer();
    input.task_id = Some("task-1".to_string());
    let sent = wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &input).unwrap();
    let fields = fixtures::message_fields(&fx, &sent.record.id);
    assert_eq!(
        fields.get("task_id"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "task-1".to_string()
        )),
        "explicit task binds: {fields:?}"
    );
    assert_eq!(
        fields.get("ownerEpoch"),
        Some(&wefton_foundation::core_error::JsonValue::Number(
            wefton_foundation::core_error::JsonNumber::Unsigned(2)
        )),
        "explicit task stamps the epoch: {fields:?}"
    );
}

#[test]
fn info_send_with_task_of_another_worker_is_refused() {
    let fx = fixtures::fx();
    fixtures::raw_task(&fx, "task-1", "ASSIGNED", Some(fixtures::WORKER2_ID), &[]);
    fixtures::block_task(&fx, "task-1");
    set_epoch(&fx, "task-1", 1);
    let mut input = answer();
    input.task_id = Some("task-1".to_string());
    let error =
        wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &input).unwrap_err();
    assert!(
        error.message.contains(fixtures::WORKER2_ID),
        "the task gate names the assignee, on real epoch-carrying rows too: {}",
        error.message
    );
    assert_eq!(fixtures::message_count(&fx), 0);
}

#[test]
fn info_send_with_unblocked_task_of_another_worker_binds_as_context() {
    let fx = fixtures::fx();
    fixtures::raw_task(&fx, "task-1", "ASSIGNED", Some(fixtures::WORKER2_ID), &[]);
    // Real assigned rows always carry an epoch; the context bind
    // must survive it (the owner fence guards ownership moves, not
    // answers).
    set_epoch(&fx, "task-1", 1);
    let mut input = answer();
    input.task_id = Some("task-1".to_string());
    let sent = wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &input).unwrap();
    let fields = fixtures::message_fields(&fx, &sent.record.id);
    assert_eq!(
        fields.get("task_id"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "task-1".to_string()
        )),
        "unblocked tasks bind as context, so steers keep working: {fields:?}"
    );
    assert_eq!(
        fields.get("ownerEpoch"),
        Some(&wefton_foundation::core_error::JsonValue::Number(
            wefton_foundation::core_error::JsonNumber::Unsigned(1)
        )),
        "the context bind stamps the epoch it bound: {fields:?}"
    );
}

#[test]
fn info_send_with_task_from_agent_is_passthrough() {
    let fx = fixtures::fx();
    fixtures::raw_task(&fx, "task-1", "REPORTED", Some(fixtures::WORKER_ID), &[]);
    let mut input = request();
    input.from = "other-1".to_string();
    input.to = fixtures::LEAD_ID.to_string();
    input.actor = "agent:other-1".to_string();
    input.task_id = Some("task-1".to_string());
    let sent = wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &input).unwrap();
    let fields = fixtures::message_fields(&fx, &sent.record.id);
    assert_eq!(
        fields.get("task_id"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "task-1".to_string()
        )),
        "system sends keep their tag: {fields:?}"
    );
    assert!(
        !fields.contains_key("ownerEpoch"),
        "system sends stay unstamped: {fields:?}"
    );
}

#[test]
fn info_send_with_reported_task_is_refused() {
    let fx = fixtures::fx();
    fixtures::raw_task(&fx, "task-1", "REPORTED", Some(fixtures::WORKER_ID), &[]);
    let mut input = answer();
    input.task_id = Some("task-1".to_string());
    let error =
        wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &input).unwrap_err();
    assert!(
        error.message.contains("task hand-over"),
        "the refusal names the reopen command: {}",
        error.message
    );
    assert_eq!(fixtures::message_count(&fx), 0);
}

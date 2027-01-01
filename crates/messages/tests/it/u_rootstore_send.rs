//! The counter row is the one sequence source and the
//! idempotency lookup is a keyed read, over the real FileStore.
use wefton_execution_ports::clock::ClockPort as _;
use wefton_state_ports::store::StatePorts as _;

mod fixtures {
    #![allow(dead_code)]

    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};
    use wefton_contracts::usage_records::UsageBinding;
    use wefton_feature_ports::agents::{AgentLockHandle, AgentLockRequest, AgentService};
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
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

    pub const PROJECT: &str = "proj-demo";
    pub const LEAD: &str = "agent:lead-1";
    pub const LEAD_ID: &str = "lead-1";
    pub const WORKER: &str = "agent:worker-1";
    pub const WORKER_ID: &str = "worker-1";
    pub const WORKER2_ID: &str = "worker-2";
    pub const HUMAN: &str = "human:op";
    pub struct RealState {
        store: Box<dyn wefton_state_ports::store::StorePort>,
        audit: FakeAudit,
        filesystem: FakeFs,
        credentials: FakeCreds,
    }

    impl RealState {
        fn with_store(store: Box<dyn wefton_state_ports::store::StorePort>) -> Self {
            Self {
                store,
                audit: FakeAudit::default(),
                filesystem: FakeFs,
                credentials: FakeCreds,
            }
        }
    }

    impl StatePorts for RealState {
        fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
            self.store.as_ref()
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
            Ok(self.store.as_ref())
        }
    }

    pub struct Fx {
        _tmp: Option<tempfile::TempDir>,
        pub dir: std::path::PathBuf,
        pub state: Arc<RealState>,
        pub agents: Arc<FakeAgents>,
        pub tasks: TaskLifecycle,
        pub clock: Arc<FakeClock>,
        _review_graph: wefton_feature_ports::compose::ServiceGraph,
    }

    fn build(
        tmp: Option<tempfile::TempDir>,
        dir: std::path::PathBuf,
        store: Box<dyn wefton_state_ports::store::StorePort>,
    ) -> Fx {
        let state = Arc::new(RealState::with_store(store));
        let agents = Arc::new(FakeAgents::default());
        agents.set_leader(PROJECT, LEAD_ID);
        for member in [LEAD_ID, WORKER_ID, WORKER2_ID, "other-1"] {
            agents.add_member(PROJECT, member);
        }
        let clock = Arc::new(FakeClock::default());
        let graph = wefton_feature_ports::compose::service_graph(1).expect("test graph");
        let tasks = task_lifecycle(
            state.clone(),
            agents.clone(),
            std::sync::Arc::new(wefton_feature_ports::compose::service_handles(&graph)),
            clock.clone(),
        );
        Fx {
            _tmp: tmp,
            dir,
            state,
            agents,
            tasks,
            clock,
            _review_graph: graph,
        }
    }

    pub fn file_store(dir: &std::path::Path) -> wefton_storage::st_store::FileStore {
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: dir.to_owned(),
            lock_timeout: std::time::Duration::from_secs(30),
            max_cache_bytes: 0,
        })
    }

    /// Fresh FileStore-backed fixture in a temp dir. The store lives below
    /// a `projects` dir so project-scoped collections route to it.
    pub fn fx() -> Fx {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dir = tmp.path().join("projects").join("proj-demo");
        std::fs::create_dir_all(dir.join("locks")).expect("locks dir");
        let store = file_store(&dir);
        build(
            Some(tmp),
            dir,
            Box::new(store) as Box<dyn wefton_state_ports::store::StorePort>,
        )
    }

    /// FileStore-backed fixture at an existing dir (race children).
    pub fn fx_at(dir: &std::path::Path) -> Fx {
        let store = file_store(dir);
        build(
            None,
            dir.to_owned(),
            Box::new(store) as Box<dyn wefton_state_ports::store::StorePort>,
        )
    }

    /// Memory-backed fixture with the write-fault hook (crash tests).
    pub fn fx_mem(lose_ack: bool) -> (Fx, Arc<wefton_testkit::store::FakeStore>) {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dir = tmp.path().to_owned();
        let mem = Arc::new(wefton_testkit::store::FakeStore::new());
        let fx = build(
            Some(tmp),
            dir,
            Box::new(MemStore(
                mem.clone(),
                std::sync::atomic::AtomicBool::new(lose_ack),
            )) as Box<dyn wefton_state_ports::store::StorePort>,
        );
        (fx, mem)
    }

    struct MemStore(
        Arc<wefton_testkit::store::FakeStore>,
        std::sync::atomic::AtomicBool,
    );

    impl wefton_state_ports::store::StorePort for MemStore {
        // FakeStore exposes its atomic writer through commit_audited.
        // Give the fixture a local audit so fail_at counts one whole batch.
        fn commit_batch(
            &self,
            changes: &[wefton_state_ports::store::AuditedChange],
        ) -> Result<DurableCommit<()>, WeftonError> {
            let key = "audit.obligation/73656e64".to_owned();
            let event = wefton_state_ports::audit::sanitize_audit_event(
                "human:test",
                "message.send",
                &JsonValue::Null,
                &JsonValue::Null,
                &JsonValue::Object(BTreeMap::from([(
                    "outboxKey".into(),
                    JsonValue::String(key.clone()),
                )])),
                &wefton_foundation::redact::held_value_registry(),
            )?;
            self.0.commit_audited(
                changes,
                &[wefton_state_ports::store::AuditObligation {
                    key,
                    event,
                    after_seq: 0,
                }],
            )?;
            if self.1.swap(false, std::sync::atomic::Ordering::SeqCst) {
                return Err(fake_error(
                    ErrorCode::IoError,
                    "lost commit acknowledgement",
                ));
            }
            Ok(DurableCommit { value: () })
        }

        fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
            self.0.get(collection, id)
        }
        fn list(
            &self,
            collection: &str,
            predicate: &dyn Fn(&StoredRecord) -> bool,
        ) -> Result<Vec<StoredRecord>, WeftonError> {
            self.0.list(collection, predicate)
        }
        fn insert(
            &self,
            collection: &str,
            record: &InsertRecord,
        ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
            self.0.insert(collection, record)
        }
        fn update(
            &self,
            collection: &str,
            id: &str,
            expected_version: Option<u64>,
            mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
        ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
            self.0.update(collection, id, expected_version, mutator)
        }
        fn update_many(
            &self,
            collection: &str,
            patches: &[wefton_state_ports::store::VersionedPatch],
        ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
            self.0.update_many(collection, patches)
        }
        fn delete(
            &self,
            collection: &str,
            id: &str,
            expected_version: Option<u64>,
        ) -> Result<DurableCommit<bool>, WeftonError> {
            self.0.delete(collection, id, expected_version)
        }
        fn prune(
            &self,
            collection: &str,
            predicate: &dyn Fn(&StoredRecord) -> bool,
            dry_run: bool,
        ) -> Result<Vec<String>, WeftonError> {
            self.0.prune(collection, predicate, dry_run)
        }
        fn archive_and_prune(
            &self,
            collection: &str,
            archive_collection: &str,
            predicate: &dyn Fn(&StoredRecord) -> bool,
            summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
        ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
            self.0
                .archive_and_prune(collection, archive_collection, predicate, summarize)
        }
        fn commit_audited(
            &self,
            changes: &[wefton_state_ports::store::AuditedChange],
            obligations: &[wefton_state_ports::store::AuditObligation],
        ) -> Result<DurableCommit<()>, WeftonError> {
            self.0.commit_audited(changes, obligations)
        }
        fn commit_audited_at_head(
            &self,
            changes: &[wefton_state_ports::store::AuditedChange],
            obligations: &[wefton_state_ports::store::AuditObligation],
        ) -> Result<DurableCommit<()>, WeftonError> {
            self.0.commit_audited_at_head(changes, obligations)
        }
        fn acquire_file_lock(
            &self,
            lock_file: &std::path::Path,
            options: &wefton_state_ports::store::LockOptions,
        ) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
            self.0.acquire_file_lock(lock_file, options)
        }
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

fn request_with_key(key: &str) -> wefton_messages::msg_send::SendRequest {
    wefton_messages::msg_send::SendRequest {
        project_id: fixtures::PROJECT.to_string(),
        from: fixtures::WORKER_ID.to_string(),
        to: fixtures::LEAD_ID.to_string(),
        message_type: wefton_contracts::proto_vocab::MessageType::Info,
        body: std::collections::BTreeMap::new(),
        task_id: None,
        response_required: false,
        idempotency_key: key.to_string(),
        priority: None,
        context_policy: None,
        actor: fixtures::WORKER.to_string(),
    }
}

/// Seed `n` valid messages with seqs 1..=n in one batch commit, plus the
/// counter row when `counter` is set.
fn seed(fx: &fixtures::Fx, n: usize, counter: Option<u64>) {
    use wefton_contracts::proto_envelope::{EnvelopeInput, create_envelope};
    use wefton_state_ports::store::AuditedChange;
    let at_iso =
        wefton_messages::msg_send::message_time::format_time(fx.clock.now()).expect("clock time");
    let mut changes = Vec::with_capacity(n + 1);
    for i in 0..n {
        let envelope = create_envelope(EnvelopeInput {
            project_id: fixtures::PROJECT.to_string(),
            from: fixtures::WORKER_ID.to_string(),
            to: fixtures::LEAD_ID.to_string(),
            message_type: wefton_contracts::proto_vocab::MessageType::Info,
            body: std::collections::BTreeMap::new(),
            idempotency_key: format!("seed-{i}"),
            task_id: None,
            thread_id: None,
            correlation_id: None,
            priority: None,
            response_required: Some(false),
            message_id: Some(format!("seed-msg-{i:08}")),
            context_policy: None,
        })
        .expect("seed envelope");
        let fields = wefton_messages::msg_send::message_fields(&envelope, i as u64 + 1, &at_iso);
        changes.push(AuditedChange::Insert {
            collection: "messages".to_string(),
            record: wefton_state_ports::store::InsertRecord {
                id: envelope.message_id.clone(),
                fields,
            },
        });
    }
    if let Some(seq) = counter {
        changes.push(AuditedChange::Insert {
            collection: "message-sequences".to_string(),
            record: wefton_state_ports::store::InsertRecord {
                id: fixtures::PROJECT.to_string(),
                fields: std::collections::BTreeMap::from([(
                    "seq".to_string(),
                    wefton_foundation::core_error::JsonValue::Number(
                        wefton_foundation::core_error::JsonNumber::Unsigned(seq),
                    ),
                )]),
            },
        });
    }
    // Straight into the store's own format: 100,000 rows through
    // row-by-row commits would cost the seed, not the send.
    let direct = fixtures::file_store(&fx.dir);
    wefton_storage::st_store::plant_records_bulk(&direct, &changes).expect("seed batch");
}

fn message_seqs(fx: &fixtures::Fx) -> Vec<u64> {
    let mut seqs: Vec<u64> = fx
        .state
        .store()
        .list("messages", &|_| true)
        .expect("list messages")
        .iter()
        .map(wefton_messages::msg_send::message_sequence)
        .collect();
    seqs.sort_unstable();
    seqs
}

#[test]
fn counter_send_scans_nothing() {
    let fx = fixtures::fx();
    seed(&fx, 2_000, Some(2_000));
    wefton_storage::st_store::reset_scan_decodes();
    let result = wefton_messages::msg_send::send_message(
        &fixtures::sender(&fx),
        &request_with_key("fresh-one"),
    )
    .expect("send");
    assert_eq!(result.record.seq, 2_001);
    assert_eq!(
        wefton_storage::st_store::scan_decodes(),
        0,
        "a counter send decodes no collection rows"
    );
}

#[test]
fn replay_by_key_scans_nothing() {
    let fx = fixtures::fx();
    seed(&fx, 2_000, Some(2_000));
    let sender = fixtures::sender(&fx);
    let first = wefton_messages::msg_send::send_message(&sender, &request_with_key("replay-me"))
        .expect("first send");
    wefton_storage::st_store::reset_scan_decodes();
    let second = wefton_messages::msg_send::send_message(&sender, &request_with_key("replay-me"))
        .expect("replay send");
    assert_eq!(second.record.id, first.record.id);
    assert_eq!(
        wefton_storage::st_store::scan_decodes(),
        0,
        "an idempotent replay decodes no collection rows"
    );
    assert_eq!(message_seqs(&fx).len(), 2_001);
}

#[test]
fn missing_counter_backfills_once_from_largest() {
    let fx = fixtures::fx();
    seed(&fx, 500, None);
    let sender = fixtures::sender(&fx);
    let first = wefton_messages::msg_send::send_message(&sender, &request_with_key("backfill-one"))
        .expect("first send");
    assert_eq!(first.record.seq, 501);
    let counter = fx
        .state
        .store()
        .get("message-sequences", fixtures::PROJECT)
        .expect("get counter")
        .expect("counter row exists");
    assert_eq!(wefton_messages::msg_send::message_sequence(&counter), 501);
    wefton_storage::st_store::reset_scan_decodes();
    let second =
        wefton_messages::msg_send::send_message(&sender, &request_with_key("backfill-two"))
            .expect("second send");
    assert_eq!(second.record.seq, 502);
    assert_eq!(
        wefton_storage::st_store::scan_decodes(),
        0,
        "after the backfill no send scans the collection again"
    );
}

#[test]
fn send_cost_is_flat_in_collection_size() {
    // All three sizes run before any assert so the log always carries the
    // before/after numbers.
    let mut observed = Vec::new();
    for n in [100usize, 10_000, 100_000] {
        let fx = fixtures::fx();
        seed(&fx, n, Some(n as u64));
        wefton_storage::st_store::reset_scan_decodes();
        let start = std::time::Instant::now();
        let result = wefton_messages::msg_send::send_message(
            &fixtures::sender(&fx),
            &request_with_key("flat-cost"),
        )
        .expect("send");
        let elapsed = start.elapsed();
        let decodes = wefton_storage::st_store::scan_decodes();
        eprintln!(
            "ROOTSTORE-SEND-BENCH n={n} seq={} decodes={decodes} ms={}",
            result.record.seq,
            elapsed.as_millis()
        );
        observed.push((n, result.record.seq, decodes));
    }
    for (n, seq, decodes) in observed {
        assert_eq!(seq, n as u64 + 1, "n={n}: the send takes the next seq");
        assert!(
            decodes <= 2,
            "n={n}: a send decodes at most the rows it returns, got {decodes}"
        );
    }
}

/// Seed the memory store with plain inserts before arming the batch fault.
fn seed_mem(fx: &fixtures::Fx, n: usize, counter: Option<u64>) {
    use wefton_contracts::proto_envelope::{EnvelopeInput, create_envelope};
    let at_iso =
        wefton_messages::msg_send::message_time::format_time(fx.clock.now()).expect("clock time");
    for i in 0..n {
        let envelope = create_envelope(EnvelopeInput {
            project_id: fixtures::PROJECT.to_string(),
            from: fixtures::WORKER_ID.to_string(),
            to: fixtures::LEAD_ID.to_string(),
            message_type: wefton_contracts::proto_vocab::MessageType::Info,
            body: std::collections::BTreeMap::new(),
            idempotency_key: format!("seed-{i}"),
            task_id: None,
            thread_id: None,
            correlation_id: None,
            priority: None,
            response_required: Some(false),
            message_id: Some(format!("seed-msg-{i:08}")),
            context_policy: None,
        })
        .expect("seed envelope");
        let fields = wefton_messages::msg_send::message_fields(&envelope, i as u64 + 1, &at_iso);
        fx.state
            .store()
            .insert(
                "messages",
                &wefton_state_ports::store::InsertRecord {
                    id: envelope.message_id.clone(),
                    fields,
                },
            )
            .expect("seed insert");
    }
    if let Some(seq) = counter {
        fx.state
            .store()
            .insert(
                "message-sequences",
                &wefton_state_ports::store::InsertRecord {
                    id: fixtures::PROJECT.to_string(),
                    fields: std::collections::BTreeMap::from([(
                        "seq".to_string(),
                        wefton_foundation::core_error::JsonValue::Number(
                            wefton_foundation::core_error::JsonNumber::Unsigned(seq),
                        ),
                    )]),
                },
            )
            .expect("seed counter");
    }
}

#[test]
fn stop_between_counter_and_message_leaves_no_duplicate() {
    for fail_at in [1u64, 2] {
        // The counter, request and message now have one commit boundary.
        // Cut before that commit, then after it but before its acknowledgement.
        let (fx, mem) = fixtures::fx_mem(fail_at == 2);
        seed_mem(&fx, 3, Some(3));
        mem.reset_writes((fail_at == 1).then_some(1));
        let failed = wefton_messages::msg_send::send_message(
            &fixtures::sender(&fx),
            &request_with_key("crash-key"),
        );
        assert!(
            failed.is_err(),
            "fail_at={fail_at}: the stopped send must report its error"
        );
        let committed = fail_at == 2;
        assert_eq!(message_seqs(&fx).len(), if committed { 4 } else { 3 });
        assert_eq!(
            fx.state
                .store()
                .list("turn-retries", &|_| true)
                .unwrap()
                .len(),
            usize::from(committed)
        );
        mem.reset_writes(None);
        let result = wefton_messages::msg_send::send_message(
            &fixtures::sender(&fx),
            &request_with_key("crash-key"),
        )
        .expect("retry after the stop");
        assert_eq!(result.record.seq, 4);
        let seqs = message_seqs(&fx);
        assert_eq!(
            seqs.len(),
            4,
            "fail_at={fail_at}: exactly one message lands"
        );
        let mut sorted = seqs.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), 4, "fail_at={fail_at}: seqs stay unique");
        assert!(
            result.record.seq > 3,
            "fail_at={fail_at}: the retried send moves past the stopped one"
        );
    }
}

const RACE_PER_CHILD: usize = 10;

#[test]
fn race_child_sends() {
    let (Some(dir), Some(tag)) = (
        std::env::var("WEFTON_ROOTSTORE_RACE_DIR").ok(),
        std::env::var("WEFTON_ROOTSTORE_RACE_TAG").ok(),
    ) else {
        eprintln!("SKIP: only runs as a child of its parent test");
        return;
    };
    let fx = fixtures::fx_at(std::path::Path::new(&dir));
    let sender = fixtures::sender(&fx);
    let mut seqs = Vec::new();
    for i in 0..RACE_PER_CHILD {
        let result = wefton_messages::msg_send::send_message(
            &sender,
            &request_with_key(&format!("race-{tag}-{i}")),
        )
        .expect("race send");
        seqs.push(result.record.seq);
    }
    std::fs::write(
        std::path::Path::new(&dir).join(format!("race-{tag}.seqs")),
        seqs.iter()
            .map(u64::to_string)
            .collect::<Vec<_>>()
            .join("\n"),
    )
    .expect("write seqs");
}

#[test]
fn send_race_two_processes_unique_seq() {
    if std::env::var("WEFTON_ROOTSTORE_RACE_DIR").is_ok() {
        return;
    }
    // The parent fixture stays alive so the shared store dir outlives
    // both children.
    let fx = fixtures::fx();
    let dir_path = fx.dir.clone();
    seed(&fx, 0, Some(0));
    let mut children = Vec::new();
    for tag in ["a", "b"] {
        let child = std::process::Command::new(std::env::current_exe().expect("current exe"))
            .args([
                "u_rootstore_send::race_child_sends",
                "--exact",
                "--nocapture",
            ])
            .env("WEFTON_ROOTSTORE_RACE_DIR", &dir_path)
            .env("WEFTON_ROOTSTORE_RACE_TAG", tag)
            .spawn()
            .expect("spawn race child");
        children.push((tag, child));
    }
    for (tag, mut child) in children {
        let status = child.wait().expect("wait race child");
        assert!(status.success(), "race child {tag} failed: {status}");
    }
    let fx = fixtures::fx_at(&dir_path);
    let seqs = message_seqs(&fx);
    assert_eq!(seqs.len(), 2 * RACE_PER_CHILD);
    let mut sorted = seqs.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted, seqs, "two racing processes take distinct seqs");
    let counter = fx
        .state
        .store()
        .get("message-sequences", fixtures::PROJECT)
        .expect("get counter")
        .expect("counter row exists");
    assert_eq!(
        wefton_messages::msg_send::message_sequence(&counter),
        (2 * RACE_PER_CHILD) as u64
    );
}

/// A move staged after another write to the same
/// task inside one public project_command hands back the version the
/// store will really write (first staged + 1), not its own staged
/// version + 1. Over the real FileStore, whose command collapses one
/// row's writes.
#[test]
fn move_after_a_staged_write_returns_the_version_the_store_writes() {
    use wefton_foundation::core_error::JsonValue;
    use wefton_messages::task_lifecycle::{TaskCreateRequest, create_task, delegate_task};
    use wefton_state_ports::store::project_command;
    let fx = fixtures::fx();
    let task = create_task(
        &fx.tasks,
        &TaskCreateRequest {
            tier: None,
            project_id: fixtures::PROJECT.to_string(),
            actor: fixtures::LEAD.to_string(),
            description: "Implement the requested change".to_string(),
            acceptance_criteria: vec!["Result verified".to_string()],
            dependencies: Vec::new(),
            assignee_agent_id: None,
            directive_source: None,
            meta: None,
            hops_max: None,
            mod_snapshot: None,
        },
    )
    .unwrap();
    let store = fx.state.store();
    let before = store.get("tasks", &task.id).unwrap().unwrap();
    assert_eq!(before.version, 1);
    let returned = std::cell::Cell::new(0u64);
    project_command(store, fixtures::PROJECT, false, || {
        store.update("tasks", &task.id, Some(1), &mut |row| {
            row.fields.insert(
                "description".to_string(),
                JsonValue::String("a staged change".to_string()),
            );
            Ok(None)
        })?;
        let moved = delegate_task(
            &fx.tasks,
            &task.id,
            fixtures::LEAD,
            fixtures::WORKER_ID,
            None,
        )?;
        let staged = store.get("tasks", &task.id)?.unwrap();
        assert_eq!(
            moved.version, staged.version,
            "the move hands back what the store will write"
        );
        returned.set(moved.version);
        Ok(())
    })
    .unwrap();
    let final_row = store.get("tasks", &task.id).unwrap().unwrap();
    assert_eq!(final_row.version, 2);
    assert_eq!(returned.get(), 2, "one too high without the fix");
}

#[test]
fn late_word_respects_publication_and_reopens_atomically() {
    use fixtures::{LEAD, LEAD_ID, PROJECT, WORKER_ID};
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::InsertRecord;
    let text = |s: &str| JsonValue::String(s.into());
    for publishing in [true, false] {
        let (fx, mem) = fixtures::fx_mem(false);
        let store = fx.state.store();
        let insert = |collection, id: &str, fields| {
            store
                .insert(
                    collection,
                    &InsertRecord {
                        id: id.into(),
                        fields,
                    },
                )
                .unwrap();
        };
        let id = "task-1";
        insert(
            "tasks",
            id,
            [
                ("projectId".into(), text(PROJECT)),
                ("state".into(), text("REPORTED")),
                ("assignee".into(), text(WORKER_ID)),
            ]
            .into(),
        );
        insert(
            "leases",
            PROJECT,
            [("holderId".into(), text(LEAD_ID))].into(),
        );
        if publishing {
            insert(
                "integration-batches",
                "batch-1",
                [
                    ("projectId".into(), text(PROJECT)),
                    ("state".into(), text("publishing")),
                    (
                        "publishingMembers".into(),
                        JsonValue::Object([(id.into(), JsonValue::Null)].into()),
                    ),
                ]
                .into(),
            );
        } else {
            mem.reset_writes(Some(1));
        }
        let mut request = request_with_key("late-word");
        request.from = LEAD_ID.into();
        request.actor = LEAD.into();
        request.to = WORKER_ID.into();
        request.task_id = Some(id.into());
        request.body = [
            ("kind".into(), text("steer")),
            ("text".into(), text("Check the second file too")),
        ]
        .into();
        let send = || wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &request);
        let before = mem.snapshot();
        let error = send().unwrap_err();
        assert_eq!(mem.snapshot(), before);
        if publishing {
            assert_eq!(
                error.details.get("reason"),
                Some(&text("task_send_refused_publishing"))
            );
            assert_eq!(error.details.get("batch"), Some(&text("batch-1")));
        } else {
            assert_eq!(mem.writes(), 1);
            mem.reset_writes(None);
            let sent = send().unwrap();
            assert_eq!(send().unwrap().record.id, sent.record.id);
            assert_eq!(message_seqs(&fx), [1]);
            let message = store.get("messages", &sent.record.id).unwrap().unwrap();
            assert_eq!(message.fields.get("reopenedTask"), Some(&text(id)));
            assert_eq!(message.fields.get("forWorkOf"), Some(&text(id)));
            let task = store.get("tasks", id).unwrap().unwrap();
            assert_eq!(task.fields.get("state"), Some(&text("ASSIGNED")));
        }
    }
}

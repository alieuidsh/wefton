use super::*;

struct FixtureHandle {
    pub(super) released: Arc<AtomicUsize>,
}

impl AgentLockHandle for FixtureHandle {
    fn path(&self) -> std::path::PathBuf {
        "/fixture/lock".into()
    }
    fn token(&self) -> String {
        "fixture-token".into()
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
        self.released.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

static FILE_LOCK: LazyLock<Mutex<bool>> = LazyLock::new(|| Mutex::new(false));
static FILE_LOCK_READY: LazyLock<Condvar> = LazyLock::new(Condvar::new);

struct FixtureFileLock;

impl AdvisoryLock for FixtureFileLock {
    fn touch(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

impl Drop for FixtureFileLock {
    fn drop(&mut self) {
        // Production file locks release on close, and holders drop the
        // guard without an explicit release; the fixture mirrors that so
        // sequential turns in one process do not wedge the lock.
        *FILE_LOCK.lock().unwrap_or_else(|error| error.into_inner()) = false;
        FILE_LOCK_READY.notify_one();
    }
}

/// The shared in-memory store with a permissive file lock: production takes
/// an absolute audit-relay barrier path that the reused fake's lock guard
/// does not know, while every row operation keeps the fake's semantics.
pub(super) struct FixtureStore {
    pub(super) inner: turn_context_tests::FakeStore,
}

impl StorePort for FixtureStore {
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        self.inner.get(collection, id)
    }
    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        self.inner.list(collection, predicate)
    }
    fn insert(
        &self,
        collection: &str,
        record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.inner.insert(collection, record)
    }
    fn update(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
        mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.inner.update(collection, id, expected_version, mutator)
    }
    fn update_many(
        &self,
        collection: &str,
        patches: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        self.inner.update_many(collection, patches)
    }
    fn delete(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        self.inner.delete(collection, id, expected_version)
    }
    fn prune(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
        dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        self.inner.prune(collection, predicate, dry_run)
    }
    fn archive_and_prune(
        &self,
        collection: &str,
        archive_collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
        summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        self.inner
            .archive_and_prune(collection, archive_collection, predicate, summarize)
    }
    fn commit_batch(&self, changes: &[AuditedChange]) -> Result<DurableCommit<()>, WeftonError> {
        self.inner.commit_batch(changes)
    }
    fn commit_audited(
        &self,
        changes: &[AuditedChange],
        obligations: &[AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        self.inner.commit_audited(changes, obligations)
    }
    fn acquire_file_lock(
        &self,
        path: &Path,
        options: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        // Project locks go to the inner fake so its held-flag covers the
        // recovery reads the bootstrap takes under the lock; anything else
        // (the absolute audit-relay barrier) takes the permissive lock.
        if path == Path::new("locks/project-p1.lock")
            || path == Path::new("locks/effect-authorization.lock")
        {
            return self.inner.acquire_file_lock(path, options);
        }
        let held = FILE_LOCK.lock().unwrap();
        let mut held = FILE_LOCK_READY.wait_while(held, |held| *held).unwrap();
        *held = true;
        drop(held);
        Ok(Box::new(FixtureFileLock))
    }
}

pub(super) struct FixtureAudit;

impl wefton_state_ports::audit::AuditPort for FixtureAudit {
    fn read_tail(
        &self,
        _: usize,
        _: &mut dyn FnMut(u64),
    ) -> Result<Vec<wefton_state_ports::audit::AuditRecord>, WeftonError> {
        Ok(Vec::new())
    }
    fn read_since(
        &self,
        _: u64,
        _: &mut dyn FnMut(u64),
    ) -> Result<Vec<wefton_state_ports::audit::AuditRecord>, WeftonError> {
        Ok(Vec::new())
    }
    fn append(
        &self,
        _: &wefton_state_ports::audit::SanitizedAuditEvent,
        _: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditRecord, WeftonError> {
        // Settlement paths audit their outcome (recorded/record_failed);
        // the fixture accepts the write and returns a dummy record.
        Ok(wefton_state_ports::audit::AuditRecord {
            seq: 1,
            ts: std::time::UNIX_EPOCH,
            actor: String::new(),
            action: String::new(),
            scope: JsonValue::Null,
            correlation_id: JsonValue::Null,
            data: JsonValue::Null,
            prev_hash: String::new(),
            hash: String::new(),
            raw: JsonValue::Null,
        })
    }
    fn verify(
        &self,
        _: &wefton_state_ports::audit::AuditVerifyOptions,
        _: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditVerification, WeftonError> {
        panic!("unexpected audit verify");
    }
    fn archive(
        &self,
        _: &wefton_state_ports::audit::AuditArchiveRequest,
        _: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditArchiveResult, WeftonError> {
        panic!("unexpected audit archive");
    }
}

pub(super) struct FixtureFs;

impl wefton_state_ports::filesystem::FilesystemPort for FixtureFs {
    fn entry_stat(
        &self,
        _: &Path,
    ) -> Result<wefton_state_ports::filesystem::EntryStat, WeftonError> {
        panic!("unexpected filesystem stat");
    }
    fn real_path(&self, _: &Path) -> Result<std::path::PathBuf, WeftonError> {
        panic!("unexpected real path");
    }
    fn readable_dir(&self, _: &Path) -> Result<bool, WeftonError> {
        panic!("unexpected readable dir");
    }
    fn checked_path(
        &self,
        _: &Path,
        _: bool,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::PinnedEntry>, WeftonError> {
        // Nothing was left out of the launch: the notice finds no data folder.
        Err(WeftonError {
            code: wefton_foundation::core_error::ErrorCode::NotFound,
            message: "no checked path".into(),
            details: std::collections::BTreeMap::new(),
        })
    }
    fn acquire(
        &self,
        _: &wefton_state_ports::filesystem::AcquisitionRequest,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>, WeftonError> {
        panic!("unexpected filesystem acquire");
    }
    fn allocate_disposable_copy(
        &self,
        _: &wefton_state_ports::filesystem::AcquisitionRequest,
        _: &Path,
        _: &Path,
    ) -> Result<wefton_state_ports::filesystem::DisposableCopy, WeftonError> {
        panic!("unexpected disposable copy");
    }
}

pub(super) struct FixtureCred;

impl wefton_state_ports::credentials::CredentialPort for FixtureCred {
    fn save(
        &self,
        _: &wefton_contracts::usage_records::UsageLaunchContext,
        _: &[u8],
    ) -> Result<DurableCommit<wefton_state_ports::credentials::CredentialReference>, WeftonError>
    {
        panic!("unexpected credential save");
    }
    fn acquire(
        &self,
        _: &wefton_state_ports::credentials::CredentialReference,
        _: &wefton_contracts::usage_records::UsageLaunchContext,
    ) -> Result<Box<dyn wefton_state_ports::credentials::CredentialLease>, WeftonError> {
        panic!("unexpected credential acquire");
    }
}

pub(super) struct FixtureState {
    pub(super) store: FixtureStore,
    pub(super) audit: FixtureAudit,
    pub(super) filesystem: Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
    pub(super) credentials: FixtureCred,
}

impl StatePorts for FixtureState {
    fn store(&self) -> &dyn StorePort {
        &self.store
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        &self.audit
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        self.filesystem.as_ref()
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        &self.credentials
    }
    fn project_store(&self, project_id: &str) -> Result<&dyn StorePort, WeftonError> {
        assert_eq!(project_id, "p1", "the fixture hosts a single project");
        Ok(&self.store)
    }
}

pub(crate) struct FixtureAgents {
    pub(crate) released: Arc<AtomicUsize>,
    pub(crate) role: &'static str,
    pub(crate) runtime: Option<&'static str>,
}

impl AgentService for FixtureAgents {
    fn get_agent(&self, agent_id: &str) -> Result<JsonValue, WeftonError> {
        // Like production: only the fixture seats exist; anything else
        // (the role pack's "unknown" engineer, a typo) is not found. a2
        // is the project's second seat, with its own name.
        if agent_id != "a1" && agent_id != "a2" {
            return Err(WeftonError {
                code: wefton_foundation::core_error::ErrorCode::NotFound,
                message: "no such agent".into(),
                details: Default::default(),
            });
        }
        let name = if agent_id == "a2" {
            "fixture-second-seat"
        } else {
            "fixture-agent"
        };
        Ok(JsonValue::Object(BTreeMap::from([
            ("id".into(), JsonValue::String(agent_id.into())),
            ("projectId".into(), JsonValue::String("p1".into())),
            (
                "runtimePluginId".into(),
                JsonValue::String(self.runtime.unwrap_or("runtime.r").into()),
            ),
            ("role".into(), JsonValue::String(self.role.into())),
            ("name".into(), JsonValue::String(name.into())),
        ])))
    }
    fn wait_agent_lock(
        &self,
        request: &AgentLockRequest,
        _: Duration,
    ) -> Result<Box<dyn AgentLockHandle>, WeftonError> {
        assert_eq!(request.project_id, "p1");
        assert!(request.agent_id == "a1" || request.agent_id == "a2");
        Ok(Box::new(FixtureHandle {
            released: self.released.clone(),
        }))
    }
    fn roster(
        &self,
        _: &str,
    ) -> Result<Vec<wefton_feature_ports::agents::AgentRosterEntry>, WeftonError> {
        // Like get_agent above: the fixture project holds its single agent,
        // plus the leader the fixture messages come from, so sends between
        // the seat and its sender validate like production.
        let binding = |agent: &str| wefton_contracts::usage_records::UsageBinding {
            project_id: "p1".into(),
            runtime_or_route_id: self.runtime.unwrap_or("runtime.r").into(),
            opaque_source_binding: String::new(),
            pool_model_associations: Vec::new(),
            selected_at: std::time::SystemTime::UNIX_EPOCH,
            assigned_at: None,
            statuses: BTreeMap::new(),
            agent_id: Some(agent.into()),
            current_turn: None,
            latest_admitted_turn_start: None,
            configured: true,
        };
        Ok(vec![binding("a1"), binding("leader")])
    }
    fn current_leader(&self, _: &str) -> Result<Option<String>, WeftonError> {
        Ok(None)
    }
    fn admitted_work(
        &self,
        _: &str,
    ) -> Result<Vec<wefton_feature_ports::agents::AdmittedWorkSummary>, WeftonError> {
        panic!("unexpected admitted work");
    }
    fn bindings(
        &self,
        _: &str,
    ) -> Result<Vec<wefton_contracts::usage_records::UsageBinding>, WeftonError> {
        Ok(Vec::new())
    }
    fn capabilities(
        &self,
        _: &str,
    ) -> Result<Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>, WeftonError> {
        panic!("unexpected capabilities");
    }
    fn resolve_agent_id(&self, _: &str, _: Option<&str>) -> Result<String, WeftonError> {
        panic!("unexpected resolve");
    }
    fn list_agent_rows(
        &self,
        _: &str,
        _: Option<&str>,
        _: Option<&str>,
        _: bool,
    ) -> Result<Vec<JsonValue>, WeftonError> {
        panic!("unexpected list");
    }
    fn spawn_agent(
        &self,
        _: &wefton_feature_ports::agents::SpawnRequest,
    ) -> Result<JsonValue, WeftonError> {
        panic!("unexpected spawn");
    }
    fn retire_agent(
        &self,
        _: &wefton_feature_ports::agents::RetireRequest,
    ) -> Result<Vec<JsonValue>, WeftonError> {
        panic!("unexpected retire");
    }
    fn get_agent_refs(&self, _: &str) -> Result<Vec<JsonValue>, WeftonError> {
        panic!("unexpected refs");
    }
    fn inspect_agent(&self, _: &str, _: u32) -> Result<JsonValue, WeftonError> {
        panic!("unexpected inspect");
    }
    fn leader_status(&self, _: &str) -> Result<JsonValue, WeftonError> {
        panic!("unexpected leader status");
    }
    fn transfer_leadership(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: u64,
    ) -> Result<JsonValue, WeftonError> {
        panic!("unexpected transfer");
    }
    fn insights_for(
        &self,
        _: &str,
        _: &str,
        _: Option<&str>,
        _: &[String],
        _: u64,
    ) -> Result<JsonValue, WeftonError> {
        panic!("unexpected insights");
    }
    fn say_agent(
        &self,
        _: &wefton_feature_ports::messages::SayRequest,
    ) -> Result<JsonValue, WeftonError> {
        panic!("unexpected say");
    }
    fn ask_agent(
        &self,
        _: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<JsonValue, WeftonError> {
        panic!("unexpected ask");
    }
    fn begin_ask(
        &self,
        _: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<JsonValue, WeftonError> {
        panic!("unexpected begin ask");
    }
    fn wait_run(&self, _: &str, _: Duration) -> Result<JsonValue, WeftonError> {
        panic!("unexpected wait run");
    }
    fn agent_runs(
        &self,
        _: Option<&str>,
        _: Option<&str>,
        _: Option<&str>,
        _: Option<&str>,
        _: bool,
        _: Option<&str>,
    ) -> Result<Vec<JsonValue>, WeftonError> {
        panic!("unexpected runs");
    }
    fn request_status(&self, _: &str, _: &str) -> Result<JsonValue, WeftonError> {
        panic!("unexpected request status");
    }
    fn runner_status(&self, _: &str, _: &str) -> Result<JsonValue, WeftonError> {
        panic!("unexpected runner status");
    }
    fn active_worktree_count(&self, _: &str) -> Result<usize, WeftonError> {
        panic!("unexpected worktree count");
    }
}

pub(super) struct FixtureProjects;

impl ProjectService for FixtureProjects {
    fn effective_project_limits(&self, project_id: &str) -> Result<JsonValue, WeftonError> {
        assert_eq!(project_id, "p1");
        Ok(JsonValue::Object(BTreeMap::from([(
            "heartbeat_s".into(),
            JsonValue::Number(JsonNumber::Signed(FIXTURE_HEARTBEAT_S as i64)),
        )])))
    }
    fn projects(&self) -> Result<Vec<wefton_feature_ports::projects::ProjectRecord>, WeftonError> {
        panic!("unexpected projects");
    }
    fn worktrees(
        &self,
        _: &str,
    ) -> Result<Vec<wefton_feature_ports::projects::WorktreeRecord>, WeftonError> {
        panic!("unexpected worktrees");
    }
    fn select_environment(
        &self,
        _: &str,
    ) -> Result<wefton_feature_ports::projects::EnvironmentSelection, WeftonError> {
        panic!("unexpected environment");
    }
    fn set_sandbox(
        &self,
        _: &wefton_feature_ports::projects::SandboxSetRequest,
        _: Option<&mut wefton_feature_ports::projects::SandboxMutation>,
    ) -> Result<wefton_feature_ports::projects::ProjectSandbox, WeftonError> {
        panic!("unexpected sandbox");
    }
    fn active_worktree_count(&self, _: &str) -> Result<usize, WeftonError> {
        panic!("unexpected worktree count");
    }
    fn open_project(
        &self,
        _: &str,
        _: Option<&str>,
        _: Option<JsonValue>,
        _: &str,
    ) -> Result<wefton_feature_ports::projects::ProjectRecord, WeftonError> {
        panic!("unexpected open project");
    }
    fn get_project(
        &self,
        id: &str,
    ) -> Result<wefton_feature_ports::projects::ProjectRecord, WeftonError> {
        Ok(wefton_feature_ports::projects::ProjectRecord {
            id: id.into(),
            name: id.into(),
            repo: None,
            policy: JsonValue::Object(BTreeMap::new()),
            created_at: std::time::UNIX_EPOCH,
        })
    }
}

pub(super) struct FixtureUsage {
    pub(super) runtime: Option<&'static str>,
}

impl UsageService for FixtureUsage {
    fn admit_turn(
        &self,
        request: &TurnReservationRequest,
        actor: &str,
        pool: &wefton_contracts::model_ids::SeatPool,
        ignore_quota: bool,
        token: &AdmissionToken,
        _: &wefton_state_ports::store::project_lock::ProjectLock,
    ) -> Result<PreTurnAdmission, WeftonError> {
        assert_eq!(request.project_id, "p1");
        assert_eq!(
            request.runtime_plugin_id,
            self.runtime.unwrap_or("runtime.r")
        );
        // Turns of a live conversation vary the seat, the message, and the
        // model; the pool round-trips whatever admission was built with.
        assert!(request.agent_id == "a1" || request.agent_id == "a2");
        assert!(!request.message_id.is_empty());
        assert_eq!(actor, format!("agent:{}", request.agent_id));
        if let Some(model) = pool.model() {
            assert!(!model.is_empty());
        }
        assert!(!ignore_quota);
        assert!(token.matches("p1", actor));
        Ok(PreTurnAdmission::Budget(TurnReservation {
            ok: true,
            reservation_id: Some("reservation".into()),
            used: 0,
            max: None,
            window_start: None,
            window_ends: None,
            scope: None,
        }))
    }
    fn notice_body(
        &self,
        _: &wefton_contracts::usage_outcome_records::UsageNoticeCandidate,
    ) -> Result<wefton_feature_ports::usage::NoticeBody, WeftonError> {
        panic!("unexpected notice");
    }
    fn check(
        &self,
        _: &wefton_contracts::usage_check_records::CheckRequest,
        _: SystemTime,
    ) -> Result<wefton_contracts::usage_check_records::UsageCheckResult, WeftonError> {
        panic!("unexpected check");
    }
    fn collect_for_verification(
        &self,
        _: &[String],
        _: &wefton_contracts::usage_records::UsageLaunchContext,
    ) -> Result<wefton_feature_ports::usage::VerificationUsageResult, WeftonError> {
        panic!("unexpected collect");
    }
    fn fresh_quota_exhausted(
        &self,
        _: &str,
        _: Option<&str>,
        pool: &wefton_contracts::model_ids::SeatPool,
        ended: Option<&str>,
        now: SystemTime,
    ) -> Result<Option<wefton_feature_ports::usage::QuotaHold>, WeftonError> {
        use wefton_contracts::vendor_fault::QuotaDeadline;
        use wefton_feature_ports::usage::{QuotaHold, QuotaHoldSource};
        if ended != Some("short-two-limits") {
            return Ok(None);
        }
        let limit = |id: &str, scope, seconds| QuotaDeadline {
            limit_id: id.into(),
            window: "primary".into(),
            model_scope: scope,
            resets_at: now.checked_add(Duration::from_secs(seconds)),
        };
        Ok(Some(QuotaHold {
            limits: vec![
                limit("account", None, 60),
                limit("model", Some("alias".into()), 120),
            ],
            runtime: pool.runtime().into(),
            pool: "account".into(),
            quota_group: wefton_contracts::usage_records::QuotaGroup {
                pool: "account".into(),
                model_scope: None,
            },
            window: "primary".into(),
            exhausted: true,
            resets_at: now.checked_add(Duration::from_secs(60)),
            hint: String::new(),
            source: QuotaHoldSource::Reading,
        }))
    }
    fn quota_before_turn(
        &self,
        _: &str,
        _: &str,
        _: &wefton_contracts::model_ids::SeatPool,
        _: bool,
        _: SystemTime,
    ) -> Result<Option<wefton_feature_ports::usage::QuotaHold>, WeftonError> {
        panic!("unexpected quota");
    }
    fn budget_status(&self, _: &str, _: &str) -> Result<JsonValue, WeftonError> {
        panic!("unexpected budget status");
    }
    fn usage_status(&self, _: &str, _: &str) -> Result<JsonValue, WeftonError> {
        panic!("unexpected usage status");
    }
    fn refund_start_failure(
        &self,
        request: &TurnReservationRequest,
        reservation: &str,
    ) -> Result<bool, WeftonError> {
        assert!(!request.message_id.is_empty());
        assert_eq!(reservation, "reservation");
        Ok(true)
    }
}

pub(super) struct FixtureEffects;

impl EffectAuthorization for FixtureEffects {
    fn authorize_effect(
        &self,
        _: &str,
        _: &str,
        _: &EffectScope,
    ) -> Result<EffectEvidence, WeftonError> {
        panic!("already authorized");
    }
    fn with_effect(
        &self,
        _: &EffectEvidence,
        _: &str,
        _: &str,
        _: &EffectScope,
        callback: &mut dyn FnMut() -> Result<(), WeftonError>,
    ) -> Result<(), WeftonError> {
        callback()
    }
    fn with_native_writer(
        &self,
        _: &EffectEvidence,
        _: &str,
        _: &EffectScope,
        _: &[EffectScope],
        _: &mut dyn FnMut() -> Result<ProcessTreeIdentity, WeftonError>,
    ) -> Result<ProcessTreeIdentity, WeftonError> {
        panic!("unexpected writer");
    }
}

pub(super) struct FixtureLifecycle {
    pub(super) revision: u64,
}

impl LifecycleService for FixtureLifecycle {
    fn stop_intent_revision(&self, _: &PlatformScope) -> Result<u64, WeftonError> {
        Ok(self.revision)
    }
    fn register_tree(
        &self,
        _: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<wefton_contracts::platform_tree_records::TreeRegistrationResult, WeftonError> {
        panic!("unexpected register");
    }
    fn acquire_claim(
        &self,
        _: &wefton_feature_ports::lifecycle::LifecycleClaimAcquireRequest,
    ) -> Result<wefton_contracts::platform_tree_records::LifecycleClaimResult, WeftonError> {
        panic!("unexpected acquire");
    }
    fn release_claim(
        &self,
        _: &wefton_feature_ports::lifecycle::LifecycleClaimReleaseRequest,
    ) -> Result<wefton_contracts::platform_tree_records::LifecycleClaimResult, WeftonError> {
        panic!("unexpected release");
    }
    fn liveness(
        &self,
        _: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult, WeftonError> {
        panic!("unexpected liveness");
    }
    fn close(
        &self,
        _: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
        panic!("unexpected close");
    }
}

pub(super) struct FixtureMessages;

impl MessageRecovery for FixtureMessages {
    fn flush_journal(
        &self,
        _: &wefton_contracts::platform_recovery_records::RecoveryFlushRequest,
    ) -> Result<wefton_contracts::platform_recovery_records::RecoveryFlushResult, WeftonError> {
        panic!("unexpected flush");
    }
    fn settle_message(
        &self,
        _: &str,
    ) -> Result<wefton_feature_ports::messages::SettlementResult, WeftonError> {
        panic!("unexpected settle message");
    }
    fn stage_reply(
        &self,
        reply: &wefton_feature_ports::messages::ReplySettlement,
    ) -> Result<wefton_feature_ports::messages::SettlementResult, WeftonError> {
        assert_eq!(reply.project_id, "p1");
        assert!(reply.agent_id == "a1" || reply.agent_id == "a2");
        assert!(!reply.message_id.is_empty());
        Ok(wefton_feature_ports::messages::SettlementResult)
    }
    fn settle_reply(
        &self,
        _: &wefton_feature_ports::messages::ReplySettlement,
    ) -> Result<wefton_feature_ports::messages::SettlementResult, WeftonError> {
        Ok(wefton_feature_ports::messages::SettlementResult)
    }
}

pub(super) struct FixtureProcess;

impl ProcessPort for FixtureProcess {
    fn wait_exit(
        &self,
        _: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        _: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<Option<wefton_execution_ports::process::ChildExit>, WeftonError> {
        panic!("unexpected wait");
    }
    fn spawn_detached(
        &self,
        _: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError> {
        panic!("unexpected spawn");
    }
    fn spawn(
        &self,
        _: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<wefton_execution_ports::process::ChildHandle, WeftonError> {
        panic!("unexpected spawn");
    }
    fn check_fresh_identity(
        &self,
        _: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult, WeftonError> {
        panic!("unexpected identity check");
    }
    fn sample_activity(
        &self,
        _: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        panic!("unexpected sample");
    }
    fn close_tree(
        &self,
        _: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
        panic!("unexpected tree close");
    }
}

pub(super) struct FixtureGit;

impl GitRunPort for FixtureGit {
    fn run_git(
        &self,
        _: &Path,
        _: &[String],
        _: &wefton_contracts::child_env::ChildEnvironment,
        _: Option<&[u8]>,
        _repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<wefton_execution_ports::process::GitRunOutput, WeftonError> {
        panic!("unexpected git");
    }
}

pub(super) struct FixtureRunner;

impl RunnerHostPort for FixtureRunner {
    fn daemon_spawn_request(
        &self,
        _: &str,
    ) -> Result<wefton_execution_ports::process::ProcessSpawnRequest, WeftonError> {
        panic!("unexpected daemon request");
    }
    fn self_pid(&self) -> Result<u32, WeftonError> {
        panic!("unexpected pid");
    }
    fn process_start_identity(
        &self,
        _: u32,
        _: Duration,
    ) -> Result<Option<SystemTime>, WeftonError> {
        panic!("unexpected start identity");
    }
    fn terminate_tree(
        &self,
        _: u32,
        _: Option<SystemTime>,
        _: wefton_execution_ports::runner_host::RunnerTerminationPolicy,
        _: Duration,
    ) -> Result<wefton_execution_ports::runner_host::RunnerTerminationOutcome, WeftonError> {
        panic!("unexpected terminate");
    }
}

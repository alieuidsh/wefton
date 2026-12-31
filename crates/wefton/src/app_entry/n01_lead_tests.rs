#![allow(dead_code, unused_imports, clippy::duplicate_mod)]

#[path = "../../../lifecycle/tests/it/u_c4_n01_og_lifecycle_support/mod.rs"]
mod ports;

use super::{n01_agent, n01_lead};
use std::{
    collections::BTreeMap,
    path::Path,
    sync::Arc,
    time::{Duration, SystemTime},
};
use wefton_agents::agent_registry;
use wefton_contracts::proto_vocab::PluginState;
use wefton_feature_ports::{
    agents::{AgentService, SpawnRequest},
    commands::GlobalContext,
    compose::{self, BoundService, ServiceSlot},
    models::{CatalogEntry, CostPolicy, ModelService, ModelSyncSummary, RoutePolicy, SyncRequest},
    plugins::{ManifestEntry, PluginService, ProbeReport},
    sessions::AskRequest,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue as V, WeftonError};
use wefton_state_ports::audit::{
    AuditArchiveRequest, AuditArchiveResult, AuditPort, AuditRecord, AuditVerification,
    AuditVerifyOptions, SanitizedAuditEvent,
};
use wefton_state_ports::store::{InsertRecord, StatePorts, StoredRecord};

const PROJECT: &str = "project_0123456789abcdef0123456789abcdef";
type Res<T> = Result<T, WeftonError>;

struct Ready;
impl PluginService for Ready {
    fn manifest_inventory(&self) -> Res<Vec<ManifestEntry>> {
        Ok(vec![ManifestEntry {
            id: "openai.codex".into(),
            state: PluginState::Ready,
            path: None,
            plugin_version: "1".into(),
            digest: "digest".into(),
            command: None,
            serve: false,
            report_tested_at: None,
            report_status: None,
            fixture: true,
            manifest: V::Object([("kind".into(), V::String("AgentRuntimePlugin".into()))].into()),
        }])
    }
    fn approve(&self, _: &str) -> Res<ManifestEntry> {
        unreachable!()
    }
    fn probe(&self, _: &str) -> Res<ProbeReport> {
        unreachable!()
    }
}

struct Catalog;
impl ModelService for Catalog {
    fn catalog(&self) -> Res<Vec<CatalogEntry>> {
        Ok(vec![CatalogEntry {
            id: "model-one".into(),
            runtime: "openai.codex".into(),
            efforts: vec!["high".into()],
            cost_tier: wefton_feature_ports::models::CostTier::Unknown,
        }])
    }
    fn spawn_model_policy(&self) -> Res<wefton_feature_ports::models::SpawnModelPolicy> {
        Ok(wefton_feature_ports::models::SpawnModelPolicy {
            catalog: vec![wefton_feature_ports::models::SpawnCatalogEntry {
                model: "model-one".into(),
                runtime: "openai.codex".into(),
                cli_id: Some("model/1".into()),
                efforts: vec!["high".into()],
                tier: None,
            }],
            assignments: BTreeMap::new(),
        })
    }
    fn provider_identity(&self, _: &str) -> Res<CatalogEntry> {
        unreachable!()
    }
    fn route(&self, _: &str) -> Res<RoutePolicy> {
        unreachable!()
    }
    fn cost_policy(&self) -> Res<CostPolicy> {
        unreachable!()
    }
    fn sync(&self, _: &SyncRequest) -> Res<ModelSyncSummary> {
        unreachable!()
    }
    fn model_policy(&self, _: Option<&str>) -> Res<V> {
        unreachable!()
    }
}

struct Fixture {
    leadership: wefton_agents::leadership::Leadership,
    _temp: tempfile::TempDir,
    _graph: compose::ServiceGraph,
    state: Arc<wefton_storage::st_store::StorageStatePorts>,
    handles: Arc<compose::ServiceHandles>,
    context: GlobalContext,
}

struct FailingAudit;

impl AuditPort for FailingAudit {
    fn read_tail(
        &self,
        _limit: usize,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        unreachable!("lead acquisition does not read audit")
    }

    fn read_since(
        &self,
        _after_seq: u64,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        unreachable!("lead acquisition does not read audit")
    }

    fn append(
        &self,
        _event: &SanitizedAuditEvent,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditRecord, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::IoError,
            message: "injected audit failure".into(),
            details: BTreeMap::new(),
        })
    }

    fn verify(
        &self,
        _options: &AuditVerifyOptions,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditVerification, WeftonError> {
        unreachable!("lead acquisition does not verify audit")
    }

    fn archive(
        &self,
        _request: &AuditArchiveRequest,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditArchiveResult, WeftonError> {
        unreachable!("lead acquisition does not archive audit")
    }
}

struct FailingAuditState {
    inner: Arc<wefton_storage::st_store::StorageStatePorts>,
    audit: FailingAudit,
}

impl StatePorts for FailingAuditState {
    fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
        self.inner.store()
    }

    fn audit(&self) -> &dyn AuditPort {
        &self.audit
    }

    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        self.inner.filesystem()
    }

    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self.inner.credentials()
    }

    fn project_store(
        &self,
        project_id: &str,
    ) -> Result<&dyn wefton_state_ports::store::StorePort, WeftonError> {
        self.inner.project_store(project_id)
    }
}

impl Fixture {
    fn new() -> Self {
        use wefton_storage::{
            st_audit_log::{AuditLogOptions, open_audit_log},
            st_store::{FileStoreOptions, open_file_store, storage_state_ports},
        };
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let repo = root.join("repo");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q"]);
        git(
            &repo,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.test",
                "commit",
                "--allow-empty",
                "-qm",
                "base",
            ],
        );
        std::fs::create_dir(root.join("locks")).unwrap();
        let store = open_file_store(FileStoreOptions {
            dir: root.clone(),
            lock_timeout: Duration::from_secs(2),
            max_cache_bytes: 0,
        });
        let audit = open_audit_log(AuditLogOptions {
            file: root.join("audit.log"),
            lock_timeout: Duration::from_secs(2),
            max_segment_bytes: 5_000_000,
        });
        let fs = Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(&root).unwrap());
        let creds = wefton_host_state::signin_store::host_credential_store(&root, vec![]).unwrap();
        let state = Arc::new(storage_state_ports(
            store,
            audit,
            Box::new(fs.as_ref().clone()),
            Box::new(creds),
        ));
        state
            .store()
            .insert(
                "projects",
                &InsertRecord {
                    id: PROJECT.into(),
                    fields: [
                        ("name".into(), V::String("project".into())),
                        ("repo".into(), V::String(repo.to_str().unwrap().into())),
                        (
                            "createdAt".into(),
                            V::String("2026-01-01T00:00:00.000Z".into()),
                        ),
                    ]
                    .into(),
                },
            )
            .unwrap();
        let unused = Arc::new(ports::RecordingExecution::default());
        let inputs = wefton_state_ports::compose::StateInputs {
            state: state.clone(),
            filesystem: fs,
            folder_guard: unused.clone(),
            token_issuer: unused.clone(),
            token_verifier: unused.clone(),
            held: Arc::new(wefton_foundation::redact::held_value_registry()),
            data_dir: root.clone(),
        };
        let execution = wefton_execution_ports::compose::ExecutionInputs {
            retained_backend: None,
            process: Arc::new(wefton_process::tree_supervision::native_tree_supervisor(
                false,
            )),
            probe: unused.clone(),
            backend: Arc::new(wefton_isolation_backends::linux_bubblewrap::BubblewrapBackend),
            verification_probe: None,
            registration: unused.clone(),
            http: unused.clone(),
            clock: Arc::new(wefton_process::clock::NativeClock),
            platform_scope: wefton_contracts::platform_records::PlatformScope {
                os: "linux".into(),
                user_identity: "user".into(),
                data_dir_identity: root.to_string_lossy().into_owned(),
                project_id: None,
            },
            transports: vec![],
            status_exclusion: Arc::new(wefton_process::worktree_git::StatusExclusionAdapter),
            child_environment: std::env::vars().collect(),
            git_run: Arc::new(wefton_process::worktree_git::GitRunAdapter),
            runner_host: unused.clone(),
            os_events: unused.clone(),
            runtime_probe_inputs: unused,
        };
        let mut graph = compose::service_graph(2).unwrap();
        let handles = Arc::new(compose::service_handles(&graph));
        let owner = ports::graph_fixtures::owner();
        for (slot, service) in ports::graph_fixtures::bindings(&owner) {
            if !matches!(
                slot,
                ServiceSlot::Projects
                    | ServiceSlot::Agents
                    | ServiceSlot::Models
                    | ServiceSlot::Plugins
                    | ServiceSlot::Messages
                    | ServiceSlot::MessageRecovery
            ) {
                compose::bind_service(&handles, service).unwrap();
            }
        }
        compose::bind_service(&handles, BoundService::Models(Arc::new(Catalog))).unwrap();
        compose::bind_service(&handles, BoundService::Plugins(Arc::new(Ready))).unwrap();
        agent_registry::construct(&inputs, &execution, &handles).unwrap();
        wefton_projects::project_store::construct(&inputs, &execution, &handles).unwrap();
        wefton_messages::msg_send::construct(&inputs, &execution, &handles).unwrap();
        compose::open_service_graph(&mut graph, &ports::graph_fixtures::deadline()).unwrap();
        let context = GlobalContext {
            data_dir: root,
            data_source: "test".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: "linux".into(),
        };
        let leases = wefton_agents::lease_store::lease_store(
            state.clone(),
            Duration::from_millis(wefton_agents::lease_store::default_lease_ttl_ms()),
        )
        .unwrap();
        let leadership = wefton_agents::leadership::leadership(state.clone(), leases);
        Self {
            leadership,
            _temp: temp,
            _graph: graph,
            state,
            handles,
            context,
        }
    }

    fn spawn(&self, name: &str) -> String {
        let V::Object(made) = self
            .handles
            .spawn_agent(&SpawnRequest {
                project_id: PROJECT.into(),
                role: "worker".into(),
                actor: "human:test".into(),
                runtime: None,
                parent: None,
                model: None,
                effort: None,
                worktree: None,
                worktree_of: None,
                refs: vec![],
                options: vec![],
                no_create_worktree: false,
                purpose: None,
                name: Some(name.into()),
                task_class: None,
            })
            .unwrap()
        else {
            panic!("spawn result")
        };
        let Some(V::String(agent)) = made.get("id").cloned() else {
            panic!("spawn id")
        };
        agent
    }

    fn spawn_second_leader(&self, name: &str) -> String {
        let agent = self.spawn(name);
        self.state
            .project_store(PROJECT)
            .unwrap()
            .update("agents", &agent, None, &mut |record| {
                record
                    .fields
                    .insert("role".into(), V::String("leader".into()));
                Ok(None)
            })
            .unwrap();
        agent
    }

    fn step05(&self, extra: &[&str], now: SystemTime) -> Result<(i32, Vec<String>), WeftonError> {
        self.step05_with_leadership(&self.leadership, extra, now)
    }

    fn step05_with_leadership(
        &self,
        leadership: &wefton_agents::leadership::Leadership,
        extra: &[&str],
        now: SystemTime,
    ) -> Result<(i32, Vec<String>), WeftonError> {
        let mut argv: Vec<String> = [
            "--project",
            PROJECT,
            "--actor",
            "human:test",
            "--task-title",
            "first work",
            // A title alone queues no turn; this is the work.
            "--task-text",
            "first work",
        ]
        .iter()
        .map(|a| (*a).to_string())
        .collect();
        argv.extend(extra.iter().map(|a| (*a).to_string()));
        let handles = self.handles.as_ref();
        let spawner = |request: &SpawnRequest, request_id: Option<&str>| match request_id {
            Some(id) => handles.spawn_agent_for_request(request, id),
            None => handles.spawn_agent(request),
        };
        let lead = |request: &SpawnRequest, agent_id: &str| {
            n01_lead::take_leaderless_lease(handles, leadership, now, request, agent_id)
        };
        let mut lines = Vec::new();
        let code = n01_agent::dispatch_with_leadership(
            &argv,
            &self.context,
            handles,
            &spawner,
            Some(&lead),
            &mut |l| lines.push(l),
        )?;
        Ok((code, lines))
    }

    fn lead(
        &self,
        agent: &str,
        actor: &str,
        extra: &[&str],
        now: SystemTime,
    ) -> Result<serde_json::Value, WeftonError> {
        let mut argv: Vec<String> = ["--project", PROJECT, "--agent", agent, "--actor", actor]
            .iter()
            .map(|a| (*a).to_string())
            .collect();
        argv.extend(extra.iter().map(|a| (*a).to_string()));
        let mut lines = Vec::new();
        let code = n01_lead::dispatch(
            &argv,
            &self.context,
            self.handles.as_ref(),
            &self.leadership,
            now,
            &mut |l| lines.push(l),
        )?;
        assert_eq!(code, 0);
        assert_eq!(lines.len(), 1, "one JSON line: {lines:?}");
        Ok(parsed(&lines[0]))
    }

    fn rows(&self, collection: &str) -> Vec<StoredRecord> {
        self.state
            .project_store(PROJECT)
            .unwrap()
            .list(collection, &|_| true)
            .unwrap()
    }

    fn lease(&self) -> Option<StoredRecord> {
        self.state
            .project_store(PROJECT)
            .unwrap()
            .get("leases", PROJECT)
            .unwrap()
    }
}

fn git(repo: &Path, args: &[&str]) {
    let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
    let output = wefton_process::worktree_git::run_git_output(
        repo,
        &args.iter().map(|x| (*x).to_string()).collect::<Vec<_>>(),
        &std::env::vars().collect(),
        None,
        &fresh,
    )
    .unwrap();
    assert_eq!(
        output.exit_code,
        0,
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn text(record: &StoredRecord, key: &str) -> Option<String> {
    match record.fields.get(key) {
        Some(V::String(value)) => Some(value.clone()),
        _ => None,
    }
}

fn epoch(record: &StoredRecord) -> Option<u64> {
    match record.fields.get("epoch") {
        Some(V::Number(wefton_foundation::core_error::JsonNumber::Unsigned(value))) => Some(*value),
        _ => None,
    }
}

fn reason(error: &WeftonError) -> Option<String> {
    match error.details.get("reason") {
        Some(V::String(value)) => Some(value.clone()),
        _ => None,
    }
}

fn parsed(line: &str) -> serde_json::Value {
    serde_json::from_str(line).expect("one JSON line")
}

fn agent_of(lines: &[String]) -> String {
    parsed(&lines[0])["agentId"]
        .as_str()
        .expect("agentId")
        .to_string()
}

const LEADER: [&str; 4] = ["--name", "n01-leader", "--role", "leader"];

fn default_ttl() -> Duration {
    Duration::from_millis(wefton_agents::lease_store::default_lease_ttl_ms())
}

#[test]
fn lead_leaderless_leader_spawn_takes_lease() {
    let f = Fixture::new();
    let now = SystemTime::now();
    assert_eq!(f.handles.current_leader(PROJECT).unwrap(), None);
    assert!(f.lease().is_none());

    let (code, lines) = f.step05(&LEADER, now).expect("leader spawn with its ask");
    assert_eq!(code, 0);
    assert_eq!(lines.len(), 1, "{lines:?}");
    let agent = agent_of(&lines);

    let lease = f.lease().expect("lease row in the project store");
    assert_eq!(text(&lease, "leaderId").as_deref(), Some(agent.as_str()));
    assert_eq!(epoch(&lease), Some(1));
    assert_eq!(text(&lease, "actor").as_deref(), Some("human:test"));
    assert_eq!(
        f.handles.current_leader(PROJECT).unwrap().as_deref(),
        Some(agent.as_str())
    );

    let messages = f.rows("messages");
    assert_eq!(messages.len(), 1);
    assert_eq!(text(&messages[0], "from").as_deref(), Some(agent.as_str()));
    assert_eq!(f.rows("runs").len(), 1);
}

#[test]
fn lead_audit_failure_rolls_back_lease_and_names_spawned_agent() {
    let f = Fixture::new();
    let state: Arc<dyn StatePorts> = Arc::new(FailingAuditState {
        inner: f.state.clone(),
        audit: FailingAudit,
    });
    let leases = wefton_agents::lease_store::lease_store(state.clone(), default_ttl()).unwrap();
    let leadership = wefton_agents::leadership::leadership(state, leases);

    let error = f
        .step05_with_leadership(&leadership, &LEADER, SystemTime::now())
        .expect_err("audit failure after lease insertion");

    assert!(f.lease().is_none(), "the inserted lease was rolled back");
    let V::String(agent_id) = error
        .details
        .get("agentId")
        .expect("spawned agent id is attached")
    else {
        panic!("agentId is not text");
    };
    assert!(
        f.rows("agents").iter().any(|record| &record.id == agent_id),
        "the attached id names the spawned agent"
    );
    assert_eq!(error.code, ErrorCode::IoError);
    assert!(error.message.contains(agent_id), "{}", error.message);
}

#[test]
fn lead_audit_failure_on_takeover_reverts_prior_lease() {
    let f = Fixture::new();
    let now = SystemTime::now();
    let (_, lines) = f.step05(&LEADER, now).expect("first leader");
    let first = agent_of(&lines);
    let before = f.lease().expect("initial lease");
    let second = f.spawn_second_leader("second");

    let state: Arc<dyn StatePorts> = Arc::new(FailingAuditState {
        inner: f.state.clone(),
        audit: FailingAudit,
    });
    let leases = wefton_agents::lease_store::lease_store(state.clone(), default_ttl()).unwrap();
    let leadership = wefton_agents::leadership::leadership(state, leases);
    let later = now + default_ttl() + Duration::from_secs(5);

    let error = wefton_agents::leadership::acquire_leadership(
        &leadership,
        PROJECT,
        &second,
        "human:test",
        default_ttl(),
        later,
    )
    .expect_err("audit failure after takeover update");
    assert_eq!(error.code, ErrorCode::IoError);

    let after = f.lease().expect("prior lease restored");
    assert_eq!(after.fields, before.fields);
    assert_eq!(text(&after, "leaderId").as_deref(), Some(first.as_str()));
    assert_eq!(epoch(&after), Some(1));
}

#[test]
fn lead_worker_spawn_does_not_take_lease() {
    let f = Fixture::new();
    let now = SystemTime::now();
    let other = f.spawn("someone");
    let (code, lines) = f
        .step05(&["--name", "worker-1", "--from", &other], now)
        .expect("worker spawn with its ask");
    assert_eq!(code, 0);
    assert_ne!(agent_of(&lines), other);
    assert!(f.lease().is_none(), "a worker spawn never takes the lease");
    assert_eq!(f.handles.current_leader(PROJECT).unwrap(), None);
}

#[test]
fn lead_existing_live_lease_refused() {
    let f = Fixture::new();
    let now = SystemTime::now();
    let (_, lines) = f.step05(&LEADER, now).expect("first leader");
    let first = agent_of(&lines);
    let before = f.lease().expect("lease");
    let second = f.spawn_second_leader("second");

    let error = f
        .lead(&second, "human:test", &[], now)
        .expect_err("a live lease of another agent refuses");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(reason(&error).as_deref(), Some("lease_held"));
    let after = f.lease().expect("lease");
    assert_eq!(after, before, "the lease is unchanged");
    assert_eq!(text(&after, "leaderId").as_deref(), Some(first.as_str()));
}

#[test]
fn lead_expired_lease_takeover() {
    let f = Fixture::new();
    let now = SystemTime::now();
    let (_, lines) = f.step05(&LEADER, now).expect("first leader");
    let first = agent_of(&lines);
    let second = f.spawn_second_leader("second");
    assert_ne!(first, second);

    let later = now + default_ttl() + Duration::from_secs(5);
    let printed = f
        .lead(&second, "human:test", &["--ttl-ms", "30000"], later)
        .expect("expired lease is taken");
    assert_eq!(printed["projectId"], PROJECT);
    assert_eq!(printed["agentId"], second.as_str());
    assert_eq!(printed["epoch"], 2);
    assert!(
        printed["expiresAt"]
            .as_str()
            .is_some_and(|stamp| stamp.ends_with('Z'))
    );

    let lease = f.lease().expect("lease");
    assert_eq!(epoch(&lease), Some(2));
    assert_eq!(text(&lease, "leaderId").as_deref(), Some(second.as_str()));
}

#[test]
fn lead_lease_rows_project_scoped() {
    let f = Fixture::new();
    let now = SystemTime::now();
    let (_, lines) = f.step05(&LEADER, now).expect("leader");
    let agent = agent_of(&lines);

    let leases = wefton_agents::lease_store::lease_store(f.state.clone(), default_ttl()).unwrap();
    let view = wefton_agents::lease_store::live_leader(&leases, PROJECT, now)
        .unwrap()
        .expect("live leader");
    assert_eq!(view.leader_id, agent);
    assert_eq!(view.epoch, 1);

    let global = f.state.store().list("leases", &|_| true);
    assert!(
        global.map(|rows| rows.is_empty()).unwrap_or(true),
        "nothing is written to the global store"
    );
    assert_eq!(f.rows("leases").len(), 1);
}

#[test]
fn lead_actor_rules() {
    let f = Fixture::new();
    let now = SystemTime::now();
    let first = f.spawn_second_leader("first");
    let other = f.spawn_second_leader("other");
    let worker = f.spawn("worker");

    let error = wefton_agents::leadership::acquire_leadership(
        &f.leadership,
        PROJECT,
        &first,
        &format!("agent:{other}"),
        default_ttl(),
        now,
    )
    .expect_err("another agent cannot grant");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(reason(&error).as_deref(), Some("actor_not_allowed"));
    assert!(f.lease().is_none());

    let error = f
        .lead(&first, &format!("agent:{first}"), &[], now)
        .expect_err("agent lead needs a confirmation");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(reason(&error).as_deref(), Some("confirm_required"));

    let error = f.lead(&first, "human:", &[], now).expect_err("blank human");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(reason(&error).as_deref(), Some("actor_invalid"));
    assert!(f.lease().is_none());

    let error = f
        .lead(&worker, "human:test", &[], now)
        .expect_err("worker cannot lead");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(reason(&error).as_deref(), Some("not_leader_role"));
    assert!(f.lease().is_none());

    let own = wefton_agents::leadership::acquire_leadership(
        &f.leadership,
        PROJECT,
        &first,
        &format!("agent:{first}"),
        default_ttl(),
        now,
    )
    .expect("the agent acquires for itself");
    assert_eq!((own.epoch, own.leader_id.as_str()), (1, first.as_str()));
    let error = f
        .lead(&other, "human:test", &[], now)
        .expect_err("live lease of another");
    assert_eq!(error.code, ErrorCode::Conflict);
}

#[test]
fn lead_agent_self_takeover_with_confirm() {
    let f = Fixture::new();
    let now = SystemTime::now();
    let first = f.spawn_second_leader("first");
    let other = f.spawn_second_leader("other");
    let me = format!("agent:{first}");
    // No confirmation: refused before anything resolves.
    let error = f
        .lead(&first, &me, &[], now)
        .expect_err("self-takeover needs --confirm");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(reason(&error).as_deref(), Some("confirm_required"));
    assert!(f.lease().is_none());
    // The confirmation names a different agent: refused.
    let error = f
        .lead(&first, &me, &["--confirm", &other], now)
        .expect_err("mismatched confirmation refused");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(reason(&error).as_deref(), Some("confirm_required"));
    assert!(f.lease().is_none());
    // An agent takes only its own seat, never another agent's.
    let error = f
        .lead(&other, &me, &["--confirm", &other], now)
        .expect_err("taking another seat refused");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(reason(&error).as_deref(), Some("leader_required"));
    assert!(f.lease().is_none());
    // Confirmed self-takeover hands the first lease over.
    let taken = f
        .lead(&first, &me, &["--confirm", &first], now)
        .expect("confirmed self-takeover");
    assert_eq!(taken["projectId"], PROJECT);
    assert_eq!(taken["agentId"], first.as_str());
    assert_eq!(taken["epoch"], 1);
    let lease = f.lease().expect("lease");
    assert_eq!(text(&lease, "leaderId").as_deref(), Some(first.as_str()));
    // A second take loses to the live lease.
    let error = f
        .lead(
            &other,
            &format!("agent:{other}"),
            &["--confirm", &other],
            now,
        )
        .expect_err("live lease wins");
    assert_eq!(error.code, ErrorCode::Conflict);
}

#[test]
fn lead_unknown_agent_refused() {
    let f = Fixture::new();
    let error = wefton_agents::leadership::acquire_leadership(
        &f.leadership,
        PROJECT,
        "agent_missing",
        "human:test",
        default_ttl(),
        SystemTime::now(),
    )
    .expect_err("no such agent");
    assert_eq!(reason(&error).as_deref(), Some("agent_not_found"));
    assert!(f.lease().is_none());
}

#[test]
fn lead_project_open_takes_lease_for_live_leader() {
    let f = Fixture::new();
    let first = f.spawn_second_leader("leader");
    f.state
        .project_store(PROJECT)
        .unwrap()
        .update("agents", &first, None, &mut |row| {
            row.fields.insert(
                "worktree".into(),
                V::String(
                    f.context
                        .data_dir
                        .join("missing-worktree")
                        .to_string_lossy()
                        .into_owned(),
                ),
            );
            Ok(None)
        })
        .unwrap();
    let now = SystemTime::now();
    n01_lead::take_for_project(
        f.state.as_ref(),
        f.handles.as_ref(),
        &f.leadership,
        &f.context,
        PROJECT,
        "human:test",
        now,
    )
    .unwrap();
    assert_eq!(
        text(&f.lease().unwrap(), "leaderId").as_deref(),
        Some(first.as_str())
    );
    let before = f.lease().unwrap();
    let _second = f.spawn_second_leader("second");
    n01_lead::take_for_project(
        f.state.as_ref(),
        f.handles.as_ref(),
        &f.leadership,
        &f.context,
        PROJECT,
        "human:test",
        now,
    )
    .unwrap();
    assert_eq!(f.lease().unwrap(), before);
}

#[test]
fn lead_project_open_agent_actor_takes_no_lease() {
    let f = Fixture::new();
    let _leader = f.spawn_second_leader("leader");
    n01_lead::take_for_project(
        f.state.as_ref(),
        f.handles.as_ref(),
        &f.leadership,
        &f.context,
        PROJECT,
        "agent:someone",
        SystemTime::now(),
    )
    .unwrap();
    assert!(f.lease().is_none());
}

#[test]
fn acting_as_a_human_renews_the_seated_leader() {
    let fx = Fixture::new();
    let leader = fx.spawn_second_leader("leader");
    let past = SystemTime::now() - Duration::from_secs(40);
    fx.lead(&leader, "human:test", &[], past).unwrap();
    let before = text(&fx.lease().unwrap(), "expiresAt").unwrap();
    let argv = [
        "--actor".to_string(),
        "human:test".to_string(),
        "--project".to_string(),
        PROJECT.to_string(),
    ];
    n01_lead::keep_acting_leader(&argv, &fx.context);
    let after = text(&fx.lease().unwrap(), "expiresAt").unwrap();
    assert!(
        after > before,
        "a human acting on the project renews the seat: {before} -> {after}"
    );
}

#[test]
fn acting_never_revives_an_ended_lease() {
    let fx = Fixture::new();
    let leader = fx.spawn_second_leader("leader");
    // Seat the leader in the past so the 900 s lease has lapsed by now:
    // acting leaves it alone, and only a fresh acquire seats again.
    let past = SystemTime::now() - Duration::from_secs(901);
    fx.lead(&leader, "human:test", &[], past).unwrap();
    let before = text(&fx.lease().unwrap(), "expiresAt").unwrap();
    let argv = [
        "--actor".to_string(),
        "human:test".to_string(),
        "--project".to_string(),
        PROJECT.to_string(),
    ];
    n01_lead::keep_acting_leader(&argv, &fx.context);
    let after = text(&fx.lease().unwrap(), "expiresAt").unwrap();
    assert_eq!(
        after, before,
        "an ended lease is never taken up again: {before} -> {after}"
    );
}

#[test]
fn acting_without_a_project_renews_nothing() {
    let fx = Fixture::new();
    let leader = fx.spawn_second_leader("leader");
    let past = SystemTime::now() - Duration::from_secs(61);
    fx.lead(&leader, "human:test", &[], past).unwrap();
    let before = text(&fx.lease().unwrap(), "expiresAt").unwrap();
    // No --project anywhere and none in the context: an unrelated command
    // renews no lease of other projects.
    let argv = ["--actor".to_string(), "human:test".to_string()];
    n01_lead::keep_acting_leader(&argv, &fx.context);
    let after = text(&fx.lease().unwrap(), "expiresAt").unwrap();
    assert_eq!(
        after, before,
        "a command without a project renews nothing: {before} -> {after}"
    );
}

fn leader_cli(fx: &Fixture, action: &str) -> Result<Vec<u8>, WeftonError> {
    leader_cli_as(fx, action, "human:test")
}

fn leader_cli_as(fx: &Fixture, action: &str, actor: &str) -> Result<Vec<u8>, WeftonError> {
    leader_cli_with(fx, &[action], actor)
}

fn leader_cli_with(fx: &Fixture, args: &[&str], actor: &str) -> Result<Vec<u8>, WeftonError> {
    let handler = crate::commands::table()
        .into_iter()
        .find(|entry| entry.group == "leader")
        .and_then(|entry| entry.linux)
        .expect("leader handler");
    let mut words = vec!["leader".to_string()];
    words.extend(args.iter().map(|word| (*word).to_owned()));
    words.extend([
        "--project".to_string(),
        PROJECT.to_string(),
        "--actor".to_string(),
        actor.to_string(),
    ]);
    let mut out = Vec::new();
    handler(&words, &fx.context, &mut out)?;
    Ok(out)
}

#[test]
fn human_release_of_an_agent_held_seat_goes_through_the_operator_path() {
    let fx = Fixture::new();
    let leader = fx.spawn_second_leader("leader");
    let _ = &leader;
    fx.lead(&leader, "human:test", &[], SystemTime::now())
        .unwrap();
    let refused = leader_cli(&fx, "release")
        .expect_err("a plain release of a seat held by someone else fails");
    assert!(
        refused.message.contains("--force"),
        "the refusal tells the operator spelling: {}",
        refused.message
    );
    let _ = leader_cli_with(&fx, &["release", "--force"], "human:test").unwrap();
    let lease = fx.lease().expect("release keeps the row");
    assert_eq!(
        lease.fields.get("released"),
        Some(&V::Bool(true)),
        "the seat is released"
    );
}

#[test]
fn human_renew_names_the_holder_renew_command() {
    let fx = Fixture::new();
    let leader = fx.spawn_second_leader("leader");
    fx.lead(&leader, "human:test", &[], SystemTime::now())
        .unwrap();
    let error = leader_cli(&fx, "renew").unwrap_err();
    assert!(
        error.message.contains(&format!(
            "wefton leader renew --project {PROJECT} --agent {leader} --actor agent:{leader}"
        )),
        "{}",
        error.message
    );
    assert!(!error.message.is_ascii(), "{}", error.message);
    // The named command runs as printed: renewing as the holder succeeds.
    let holder = format!("agent:{leader}");
    leader_cli_with(&fx, &["renew", "--agent", &leader], &holder).unwrap();
}

#[test]
fn model_claim_acquires_releases_and_renews_no_seat() {
    let fx = Fixture::new();
    let leader = fx.spawn_second_leader("leader");
    let args = ["acquire", "--agent", leader.as_str()];
    let error = leader_cli_with(&fx, &args, "model:atlas").unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert!(fx.lease().is_none(), "no seat taken");
    fx.lead(&leader, "human:test", &[], SystemTime::now())
        .unwrap();
    let error = leader_cli_as(&fx, "renew", "model:atlas").unwrap_err();
    assert!(
        error.message.contains("renew as the holder"),
        "{}",
        error.message
    );
    let error = leader_cli_as(&fx, "release", "model:atlas").unwrap_err();
    assert!(
        !error.message.contains("--force"),
        "no operator hint for a model claim: {}",
        error.message
    );
    assert!(leader_cli_with(&fx, &["release", "--force"], "model:atlas").is_err());
    let lease = fx.lease().expect("the seat is untouched");
    assert_eq!(text(&lease, "leaderId").as_deref(), Some(leader.as_str()));
    assert_ne!(lease.fields.get("released"), Some(&V::Bool(true)));
}

#[test]
fn model_claim_transfers_no_seat() {
    let fx = Fixture::new();
    let leader = fx.spawn_second_leader("leader");
    fx.lead(&leader, "human:test", &[], SystemTime::now())
        .unwrap();
    let second = fx.spawn_second_leader("second");
    let args = ["transfer", "--to", second.as_str()];
    assert!(leader_cli_with(&fx, &args, "model:atlas").is_err());
    assert_eq!(
        text(&fx.lease().unwrap(), "leaderId").as_deref(),
        Some(leader.as_str())
    );
}

#[test]
fn model_claim_takes_no_lead_on_project_open() {
    let fx = Fixture::new();
    let _leader = fx.spawn_second_leader("leader");
    // A non-person takes nothing and is told nothing: Ok with no seat.
    n01_lead::take_for_project(
        fx.state.as_ref(),
        fx.handles.as_ref(),
        &fx.leadership,
        &fx.context,
        PROJECT,
        "model:atlas",
        SystemTime::now(),
    )
    .unwrap();
    assert!(fx.lease().is_none(), "no seat taken");
}

#[test]
fn acting_as_a_model_claim_renews_no_seat() {
    let fx = Fixture::new();
    let leader = fx.spawn_second_leader("leader");
    let _ = &leader;
    let past = SystemTime::now() - Duration::from_secs(61);
    fx.lead(&leader, "human:test", &[], past).unwrap();
    let before = text(&fx.lease().unwrap(), "expiresAt").unwrap();
    let argv = [
        "--actor".to_string(),
        "model:atlas".to_string(),
        "--project".to_string(),
        PROJECT.to_string(),
    ];
    n01_lead::keep_acting_leader(&argv, &fx.context);
    let after = text(&fx.lease().unwrap(), "expiresAt").unwrap();
    assert_eq!(after, before, "a model claim renews no seat");
}

#[test]
fn acting_as_a_human_cannot_revive_an_expired_leader() {
    let fx = Fixture::new();
    let leader = fx.spawn_second_leader("leader");
    fx.lead(
        &leader,
        "human:test",
        &[],
        SystemTime::now() - Duration::from_secs(61),
    )
    .unwrap();
    let before = fx.lease().unwrap();
    n01_lead::keep_acting_leader(&["--actor".into(), "human:test".into()], &fx.context);
    assert_eq!(fx.lease().unwrap().version, before.version);
}

#[test]
fn agent_lead_refuses_a_model_claim() {
    let fx = Fixture::new();
    let _leader = fx.spawn_second_leader("leader");
    assert!(
        fx.lead(&_leader, "model:atlas", &[], SystemTime::now())
            .is_err()
    );
    assert!(fx.lease().is_none(), "no seat taken");
}

#[test]
fn agent_lead_refuses_a_human_claim_off_the_host() {
    // A `human:<name>` shape without the person's proof takes no
    // seat: here the call rode worker-cli, so the one person
    // question fails and the seat stays empty.
    let fx = Fixture::new();
    let _leader = fx.spawn_second_leader("leader");
    let argv: Vec<String> = [
        "--project",
        PROJECT,
        "--agent",
        &_leader,
        "--actor",
        "human:made-up",
    ]
    .iter()
    .map(|word| (*word).to_string())
    .collect();
    let mut context = fx.context.clone();
    context.data_source = "worker-cli".into();
    let mut lines = Vec::new();
    let error = n01_lead::dispatch(
        &argv,
        &context,
        fx.handles.as_ref(),
        &fx.leadership,
        SystemTime::now(),
        &mut |line| lines.push(line),
    )
    .expect_err("a made-up person takes no seat");
    assert_eq!(
        error.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "lead_person_only".into()
        )),
        "{error:?}"
    );
    assert!(fx.lease().is_none(), "no seat taken");
}

#[test]
fn spawn_tier_through_the_command_writes_the_review_plan() {
    let f = Fixture::new();
    let now = SystemTime::now();
    let leader = f.spawn_second_leader("lead-seat");
    f.lead(&leader, "human:test", &[], now).expect("elect");
    let (code, _) = f
        .step05(&["--name", "worker-1", "--tier", "T1"], now)
        .expect("spawn with its ask");
    assert_eq!(code, 0);
    let tasks = f.rows("tasks");
    assert_eq!(tasks.len(), 1);
    let fields = &tasks[0].fields;
    assert_eq!(fields.get("tier"), Some(&V::String("T1".into())));
    assert!(
        matches!(fields.get("reviewPlan"), Some(V::Object(plan))
            if plan.get("review") == Some(&V::String("sampled".into()))),
        "{fields:?}"
    );
    assert!(fields.contains_key("dispatchedBy"), "{fields:?}");
}

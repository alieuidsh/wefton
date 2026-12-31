#![cfg(any(target_os = "linux", windows))]
#[allow(dead_code, unused_imports)]
#[path = "../../../lifecycle/tests/it/u_c4_n01_og_lifecycle_support/mod.rs"]
mod ports;

use crate::harness::agent_rig::*;
use std::{path::Path, sync::Arc, time::Duration};
use wefton_agents::{
    agent_lifecycle::{self, AgentLifecycle, SpawnRequest},
    agent_registry,
};
use wefton_feature_ports::{
    compose::{self, BoundService, ServiceSlot},
    models::{CatalogEntry, CostPolicy, ModelService, ModelSyncSummary, RoutePolicy, SyncRequest},
    plugins::{ManifestEntry, PluginService, ProbeReport},
};
use wefton_foundation::core_error::{ErrorCode, JsonValue as V};
use wefton_policy_rules::rbac::AgentRole;
use wefton_state_ports::store::{InsertRecord, StatePorts};

struct AssignedCatalog;

struct CommunityReady;
impl PluginService for CommunityReady {
    fn manifest_inventory(&self) -> Res<Vec<ManifestEntry>> {
        let mut entry = Ready
            .manifest_inventory()?
            .into_iter()
            .find(|entry| entry.id == "vendor.cli")
            .expect("native runtime fixture");
        entry.id = "unverified.demo".into();
        Ok(vec![entry])
    }
    fn approve(&self, _: &str) -> Res<ManifestEntry> {
        unreachable!()
    }
    fn probe(&self, _: &str) -> Res<ProbeReport> {
        unreachable!()
    }
}

#[test]
fn community_spawn_does_not_trust_an_oversized_manifest() {
    let f = Fixture::new();
    let clock = Arc::new(wefton_process::clock::NativeClock);
    let registry = Arc::new(agent_registry::agent_registry(
        f.state.clone(),
        clock.clone(),
    ));
    let lifecycle = agent_lifecycle::agent_lifecycle(
        f.state.clone(),
        f.projects.clone(),
        Arc::new(Catalog),
        Arc::new(CommunityReady),
        registry,
        clock,
    );
    let runtimes = f.root.join("runtimes");
    let community = runtimes.join("community");
    std::fs::create_dir(&runtimes).unwrap();
    std::fs::create_dir(&community).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&runtimes, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::set_permissions(&community, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let path = community.join("demo.json");
    let manifest = r#"{"effort":{"apply":{"kind":"none"},"levels":[]}}"#;
    std::fs::write(&path, manifest).unwrap();
    let mut request = f.request();
    request.runtime = Some("unverified.demo".into());
    request.effort = Some("high".into());
    request.no_create_worktree = true;
    let error = agent_lifecycle::spawn_agent(&lifecycle, &request)
        .expect_err("small manifest forbids effort");
    assert!(
        error.message.contains("effort") || error.message.contains("強度"),
        "{error:?}"
    );
    let at_limit = format!("{manifest}{}", " ".repeat(262_144 - manifest.len()));
    std::fs::write(&path, &at_limit).unwrap();
    let error = agent_lifecycle::spawn_agent(&lifecycle, &request)
        .expect_err("a manifest at the limit is read");
    assert!(
        error.message.contains("effort") || error.message.contains("強度"),
        "{error:?}"
    );
    std::fs::write(&path, format!("{at_limit} ")).unwrap();
    agent_lifecycle::spawn_agent(&lifecycle, &request)
        .expect("oversized manifest is left for launch admission");
}

#[cfg(target_os = "linux")]
#[test]
fn community_set_model_cli_reads_no_more_than_the_manifest_limit() {
    use crate::harness::{
        Prod,
        review_loop::{AUTHOR, LEADER},
    };
    use std::os::unix::fs::PermissionsExt;
    let h = Prod::new();
    h.seed_project(PROJECT);
    h.seed_message_agents(PROJECT, LEADER, AUTHOR);
    h.state_inputs()
        .state
        .project_store(PROJECT)
        .unwrap()
        .update("agents", AUTHOR, None, &mut |row| {
            row.fields.insert(
                "runtimePluginId".into(),
                V::String("unverified.demo".into()),
            );
            row.fields
                .insert("modelId".into(), V::String("runtime-default".into()));
            Ok(None)
        })
        .unwrap();
    h.seed_runtime("unverified.demo");
    let runtimes = h.data_dir().join("runtimes");
    let community = runtimes.join("community");
    std::fs::create_dir_all(&community).unwrap();
    std::fs::set_permissions(&runtimes, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::set_permissions(&community, std::fs::Permissions::from_mode(0o700)).unwrap();
    let path = community.join("demo.json");
    let manifest = r#"{"effort":{"apply":{"kind":"none"},"levels":[]}}"#;
    let at_limit = format!("{manifest}{}", " ".repeat(262_144 - manifest.len()));
    std::fs::write(&path, &at_limit).unwrap();
    let select = || {
        h.run_cli(&[
            "agent",
            "set-model",
            AUTHOR,
            "--effort",
            "high",
            "--project",
            PROJECT,
            "--actor",
            "human:test",
        ])
    };
    let small = select();
    assert!(!small.status.success(), "{}", small.stdout_str());
    assert!(
        small.stderr_str().contains("effort") || small.stderr_str().contains("強度"),
        "{}",
        small.stderr_str()
    );
    std::fs::write(&path, format!("{at_limit} ")).unwrap();
    let large = select();
    assert!(
        large.status.success(),
        "{} {}",
        large.stdout_str(),
        large.stderr_str()
    );
}

impl ModelService for AssignedCatalog {
    fn catalog(&self) -> Res<Vec<CatalogEntry>> {
        Catalog.catalog()
    }
    fn spawn_model_policy(&self) -> Res<wefton_feature_ports::models::SpawnModelPolicy> {
        let mut policy = Catalog.spawn_model_policy()?;
        policy.assignments.insert(
            "cli".into(),
            [(
                "worker".into(),
                wefton_feature_ports::models::SpawnAssignment {
                    model: "model-one".into(),
                    effort: Some("high".into()),
                },
            )]
            .into(),
        );
        Ok(policy)
    }
    fn provider_identity(&self, id: &str) -> Res<CatalogEntry> {
        Catalog.provider_identity(id)
    }
    fn route(&self, id: &str) -> Res<RoutePolicy> {
        Catalog.route(id)
    }
    fn cost_policy(&self) -> Res<CostPolicy> {
        Catalog.cost_policy()
    }
    fn sync(&self, request: &SyncRequest) -> Res<ModelSyncSummary> {
        Catalog.sync(request)
    }
    fn model_policy(&self, project: Option<&str>) -> Res<V> {
        Catalog.model_policy(project)
    }
}

struct SrWf10Catalog;
impl ModelService for SrWf10Catalog {
    fn catalog(&self) -> Res<Vec<CatalogEntry>> {
        Ok(vec![
            CatalogEntry {
                id: "model-one".into(),
                runtime: "cli".into(),
                efforts: vec!["high".into(), "medium".into()],
                cost_tier: wefton_feature_ports::models::CostTier::Unknown,
            },
            CatalogEntry {
                id: "model-two".into(),
                runtime: "cli".into(),
                efforts: vec!["low".into()],
                cost_tier: wefton_feature_ports::models::CostTier::Unknown,
            },
            CatalogEntry {
                id: "model-three".into(),
                runtime: "cli".into(),
                efforts: vec![],
                cost_tier: wefton_feature_ports::models::CostTier::Unknown,
            },
        ])
    }
    fn spawn_model_policy(&self) -> Res<wefton_feature_ports::models::SpawnModelPolicy> {
        Ok(wefton_feature_ports::models::SpawnModelPolicy {
            catalog: vec![
                wefton_feature_ports::models::SpawnCatalogEntry {
                    model: "model-one".into(),
                    runtime: "cli".into(),
                    cli_id: Some("model/1".into()),
                    efforts: vec!["high".into(), "medium".into()],
                    tier: None,
                },
                wefton_feature_ports::models::SpawnCatalogEntry {
                    model: "model-two".into(),
                    runtime: "cli".into(),
                    cli_id: None,
                    efforts: vec!["low".into()],
                    tier: None,
                },
                wefton_feature_ports::models::SpawnCatalogEntry {
                    model: "model-three".into(),
                    runtime: "cli".into(),
                    cli_id: None,
                    efforts: vec![],
                    tier: None,
                },
            ],
            assignments: [(
                "cli".into(),
                [(
                    "worker".into(),
                    wefton_feature_ports::models::SpawnAssignment {
                        model: "model-one".into(),
                        effort: Some("high".into()),
                    },
                )]
                .into(),
            )]
            .into(),
        })
    }
    fn provider_identity(&self, id: &str) -> Res<CatalogEntry> {
        Catalog.provider_identity(id)
    }
    fn route(&self, id: &str) -> Res<RoutePolicy> {
        Catalog.route(id)
    }
    fn cost_policy(&self) -> Res<CostPolicy> {
        Catalog.cost_policy()
    }
    fn sync(&self, request: &SyncRequest) -> Res<ModelSyncSummary> {
        Catalog.sync(request)
    }
    fn model_policy(&self, project: Option<&str>) -> Res<V> {
        Catalog.model_policy(project)
    }
}

fn sr_wf_10_lifecycle(f: &Fixture) -> AgentLifecycle {
    let clock = Arc::new(wefton_process::clock::NativeClock);
    let registry = Arc::new(agent_registry::agent_registry(
        f.state.clone(),
        clock.clone(),
    ));
    agent_lifecycle::agent_lifecycle(
        f.state.clone(),
        f.projects.clone(),
        Arc::new(SrWf10Catalog),
        Arc::new(Ready),
        registry,
        clock,
    )
}

#[test]
fn researcher_and_dispatcher_use_worker_model_assignment() {
    for role in [AgentRole::Researcher, AgentRole::Dispatcher] {
        let f = Fixture::new();
        let clock = Arc::new(wefton_process::clock::NativeClock);
        let registry = Arc::new(agent_registry::agent_registry(
            f.state.clone(),
            clock.clone(),
        ));
        let lifecycle = agent_lifecycle::agent_lifecycle(
            f.state.clone(),
            f.projects.clone(),
            Arc::new(AssignedCatalog),
            Arc::new(Ready),
            registry,
            clock,
        );
        let mut request = f.request();
        request.role = role;
        request.no_create_worktree = true;
        request.effort = Some("high".into());
        let result = agent_lifecycle::spawn_agent(&lifecycle, &request).unwrap();
        assert_eq!(result.agent.effort.as_deref(), Some("high"));
    }
}
struct Fixture {
    _temp: tempfile::TempDir,
    _graph: compose::ServiceGraph,
    state: Arc<wefton_storage::st_store::StorageStatePorts>,
    lifecycle: AgentLifecycle,
    projects: Arc<dyn wefton_feature_ports::projects::ProjectService>,
    handles: Arc<compose::ServiceHandles>,
    root: std::path::PathBuf,
    repo: std::path::PathBuf,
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
                os: if cfg!(windows) { "windows" } else { "linux" }.into(),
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
            ) {
                compose::bind_service(&handles, service).unwrap();
            }
        }
        compose::bind_service(&handles, BoundService::Models(Arc::new(Catalog))).unwrap();
        compose::bind_service(&handles, BoundService::Plugins(Arc::new(Ready))).unwrap();
        agent_registry::construct(&inputs, &execution, &handles).unwrap();
        wefton_projects::project_store::construct(&inputs, &execution, &handles).unwrap();
        compose::open_service_graph(&mut graph, &ports::graph_fixtures::deadline()).unwrap();
        let projects = match compose::bound_service(&handles, ServiceSlot::Projects).unwrap() {
            BoundService::Projects(p) => p,
            _ => panic!("projects"),
        };
        let registry = Arc::new(agent_registry::agent_registry(
            state.clone(),
            execution.clock.clone(),
        ));
        let lifecycle = agent_lifecycle::agent_lifecycle(
            state.clone(),
            projects.clone(),
            Arc::new(Catalog),
            Arc::new(Ready),
            registry,
            execution.clock,
        );
        Self {
            _temp: temp,
            _graph: graph,
            state,
            lifecycle,
            projects,
            handles,
            root,
            repo,
        }
    }
    fn request(&self) -> SpawnRequest {
        SpawnRequest {
            project_id: PROJECT.into(),
            role: AgentRole::Worker,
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
            name: Some("worker".into()),
        }
    }
}

#[test]
fn worker_spawn_creates_worktree_and_duplicate_name_is_refused() {
    let f = Fixture::new();
    let request = f.request();
    let result = agent_lifecycle::spawn_agent(&f.lifecycle, &request).unwrap();
    assert!(result.note.as_deref().unwrap().contains("vendor.cli"));
    assert!(Path::new(result.agent.worktree.as_deref().unwrap()).is_dir());
    assert_eq!(
        f.state
            .project_store(PROJECT)
            .unwrap()
            .list("agents", &|_| true)
            .unwrap()
            .len(),
        1
    );
    let mut duplicate = request.clone();
    duplicate.name = Some("WORKER".into());
    let err = agent_lifecycle::spawn_agent(&f.lifecycle, &duplicate).unwrap_err();
    assert_eq!(err.code, ErrorCode::Conflict);
    assert_eq!(reason(&err), Some(&V::String("name_in_use".into())));
}
#[test]
fn conflict_and_unknown_model_refuse_before_worktree_creation() {
    let f = Fixture::new();
    let mut request = f.request();
    request.worktree = Some(f.root.join("manual").to_str().unwrap().into());
    request.worktree_of = Some("someone".into());
    let err = agent_lifecycle::spawn_agent(&f.lifecycle, &request).unwrap_err();
    assert_eq!(
        reason(&err),
        Some(&V::String("worktree_options_conflict".into()))
    );
    request.worktree = None;
    request.worktree_of = None;
    request.model = Some("model-onn".into());
    let err = agent_lifecycle::spawn_agent(&f.lifecycle, &request).unwrap_err();
    assert_eq!(
        reason(&err),
        Some(&V::String("model_not_in_catalog".into()))
    );
    assert!(err.message.contains("model-one"));
    assert!(
        !f.root
            .join("worktrees")
            .join(PROJECT)
            .join("worker")
            .exists()
    );
    assert!(
        f.state
            .project_store(PROJECT)
            .unwrap()
            .list("agents", &|_| true)
            .unwrap()
            .is_empty()
    );
}
#[test]
fn real_iso_audit_failure_rolls_back_created_worktree() {
    let f = Fixture::new();
    std::fs::write(f.root.join("audit.log"), b"invalid audit data\n").unwrap();
    let result = agent_lifecycle::spawn_agent(&f.lifecycle, &f.request());
    assert!(result.is_err());
    assert!(
        !f.root
            .join("worktrees")
            .join(PROJECT)
            .join("worker")
            .exists()
    );
    assert!(
        f.state
            .project_store(PROJECT)
            .unwrap()
            .list("agents", &|_| true)
            .unwrap()
            .is_empty()
    );
    let output = wefton_process::worktree_git::run_git_output(
        &f.repo,
        &[
            "branch".into(),
            "--list".into(),
            "wefton/project_01234567/worker".into(),
        ],
        &std::env::vars().collect(),
        None,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .unwrap();
    assert_eq!(output.exit_code, 0);
    assert!(output.stdout.is_empty());
}

#[test]
fn canonical_model_and_effort_are_checked_before_creation() {
    let f = Fixture::new();
    let mut req = f.request();
    req.model = Some("model/1".into());
    req.effort = Some("high".into());
    let made = agent_lifecycle::spawn_agent(&f.lifecycle, &req).unwrap();
    assert_eq!(made.agent.model_id.as_deref(), Some("model/1"));
    assert_eq!(made.agent.effort.as_deref(), Some("high"));

    let mut bad = f.request();
    bad.name = Some("other".into());
    bad.model = Some("model-one".into());
    bad.effort = Some("impossible".into());
    let error = agent_lifecycle::spawn_agent(&f.lifecycle, &bad).unwrap_err();
    assert_eq!(
        reason(&error),
        Some(&V::String("effort_not_in_model".into()))
    );
    assert!(
        !f.root
            .join("worktrees")
            .join(PROJECT)
            .join("other")
            .exists()
    );
}

#[test]
fn sr_wf_10_off_advice_model_launches() {
    let f = Fixture::new();
    let lifecycle = sr_wf_10_lifecycle(&f);
    let mut request = f.request();
    request.model = Some("model-two".into());
    request.effort = Some("low".into());
    let result = agent_lifecycle::spawn_agent(&lifecycle, &request).unwrap();
    assert_eq!(result.agent.model_id.as_deref(), Some("model-two"));
    assert_eq!(result.agent.effort.as_deref(), Some("low"));
    assert!(result.warnings.len() <= 1);
}

#[test]
fn sr_wf_10_unknown_model_refused_before_creation() {
    let f = Fixture::new();
    let lifecycle = sr_wf_10_lifecycle(&f);
    let mut request = f.request();
    request.model = Some("model-onn".into());
    let err = agent_lifecycle::spawn_agent(&lifecycle, &request).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(
        reason(&err),
        Some(&V::String("model_not_in_catalog".into()))
    );
    assert!(err.message.contains("cli"));
    assert!(err.message.contains("closest catalog id: model-one"));
    assert!(!err.message.contains("model-onn"));
    assert!(
        !f.root
            .join("worktrees")
            .join(PROJECT)
            .join("worker")
            .exists()
    );
    assert!(
        f.state
            .project_store(PROJECT)
            .unwrap()
            .list("agents", &|_| true)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn sr_wf_10_invalid_effort_refused() {
    let f = Fixture::new();
    let lifecycle = sr_wf_10_lifecycle(&f);
    let mut request = f.request();
    request.model = Some("model-one".into());
    request.effort = Some("impossible".into());
    let err = agent_lifecycle::spawn_agent(&lifecycle, &request).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(reason(&err), Some(&V::String("effort_not_in_model".into())));
    assert!(
        !f.root
            .join("worktrees")
            .join(PROJECT)
            .join("worker")
            .exists()
    );
    assert!(
        f.state
            .project_store(PROJECT)
            .unwrap()
            .list("agents", &|_| true)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn sr_wf_10_empty_model_effort_use_assignment() {
    let f = Fixture::new();
    let lifecycle = sr_wf_10_lifecycle(&f);
    let request = f.request();
    let result = agent_lifecycle::spawn_agent(&lifecycle, &request).unwrap();
    assert_eq!(result.agent.effort.as_deref(), Some("high"));
    assert_eq!(result.agent.model_id, None);
    assert_eq!(
        result.agent.model_selection.model,
        agent_registry::ModelSelectionSource::Cell
    );
}

#[test]
fn sr_wf_10_blank_model_effort_refused() {
    let f = Fixture::new();
    let lifecycle = sr_wf_10_lifecycle(&f);
    let mut request = f.request();
    request.model = Some("".into());
    let err = agent_lifecycle::spawn_agent(&lifecycle, &request).unwrap_err();
    assert_eq!(
        reason(&err),
        Some(&V::String("model_not_in_catalog".into()))
    );
    let mut second = f.request();
    second.model = Some("model-one".into());
    second.effort = Some(" ".into());
    let err = agent_lifecycle::spawn_agent(&lifecycle, &second).unwrap_err();
    assert_eq!(reason(&err), Some(&V::String("effort_not_in_model".into())));
    assert!(
        f.state
            .project_store(PROJECT)
            .unwrap()
            .list("agents", &|_| true)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn sr_wf_10_invalid_effort_lists_valid_efforts() {
    let f = Fixture::new();
    let lifecycle = sr_wf_10_lifecycle(&f);
    let mut request = f.request();
    // Supplied via cli_id alias "model/1" (canonical model-one), so the
    // existing poison guard does not trigger and supported == "model-one".
    request.model = Some("model/1".into());
    request.effort = Some("impossible".into());
    let err = agent_lifecycle::spawn_agent(&lifecycle, &request).unwrap_err();
    assert_eq!(reason(&err), Some(&V::String("effort_not_in_model".into())));
    assert!(
        err.message
            .contains("effort is not supported by model-one; valid efforts: high, medium"),
        "unexpected message: {}",
        err.message
    );
    assert!(!err.message.contains("impossible"));
}

#[test]
fn sr_wf_10_effort_on_an_effortless_row_states_no_choice() {
    let f = Fixture::new();
    let lifecycle = sr_wf_10_lifecycle(&f);
    let mut request = f.request();
    request.model = Some("model-three".into());
    request.effort = Some("high".into());
    let err = agent_lifecycle::spawn_agent(&lifecycle, &request).unwrap_err();
    assert_eq!(reason(&err), Some(&V::String("effort_not_in_model".into())));
    assert!(
        err.message.contains("takes no effort choice in this mode"),
        "unexpected message: {}",
        err.message
    );
    assert!(!err.message.contains("valid efforts:"), "{}", err.message);
}

#[test]
fn unfinished_plugin_owner_refuses_without_panicking_or_creating_a_worktree() {
    let fixture = Fixture::new();
    let clock = Arc::new(wefton_process::clock::NativeClock);
    let registry = Arc::new(agent_registry::agent_registry(
        fixture.state.clone(),
        clock.clone(),
    ));
    let plugins = Arc::new(wefton_plugins::registry::plugin_registry(
        fixture.state.clone(),
    ));
    let lifecycle = agent_lifecycle::agent_lifecycle(
        fixture.state.clone(),
        fixture.projects.clone(),
        Arc::new(Catalog),
        plugins,
        registry,
        clock,
    );
    let error = agent_lifecycle::spawn_agent(&lifecycle, &fixture.request()).unwrap_err();
    assert_eq!(error.code, ErrorCode::PluginNotReady);
    assert_eq!(reason(&error), Some(&V::String("plugin_not_ready".into())));
    assert!(
        !fixture
            .root
            .join("worktrees")
            .join(PROJECT)
            .join("worker")
            .exists()
    );
}

#[test]
fn composed_agent_service_spawns_and_reports_the_worktree() {
    use wefton_feature_ports::agents::{AgentService, SpawnRequest as PortRequest};
    let f = Fixture::new();
    let base = wefton_execution_ports::process::GitRunPort::head_commit(
        &wefton_process::worktree_git::GitRunAdapter,
        &f.repo,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .unwrap();
    let request = PortRequest {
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
        name: Some("facade".into()),
        task_class: None,
    };
    let V::Object(result) = f.handles.spawn_agent(&request).unwrap() else {
        panic!("spawn result")
    };
    assert_eq!(
        result.get("modelSource"),
        Some(&V::String("assignment".into()))
    );
    let Some(V::Array(warnings)) = result.get("warnings") else {
        panic!("spawn warnings")
    };
    assert!(
        warnings
            .iter()
            .any(|item| matches!(item, V::String(text) if text.contains("vendor.cli")))
    );
    assert!(
        warnings
            .iter()
            .any(|item| matches!(item, V::String(text) if text.contains("created worktree")))
    );
    assert!(
        f.root
            .join("worktrees")
            .join(PROJECT)
            .join("facade")
            .is_dir()
    );
    let V::String(id) = &result["id"] else {
        panic!("spawn result has no agent ID");
    };
    let agent = f
        .state
        .project_store(PROJECT)
        .unwrap()
        .get("agents", id)
        .unwrap()
        .unwrap();
    assert_eq!(
        agent.fields.get("base"),
        Some(&V::String(base)),
        "spawned worker must persist the allocation base used by review"
    );
}

#[test]
fn composed_spawn_accepts_role_set_and_preserves_wire_roles() {
    use wefton_feature_ports::agents::{AgentService, SpawnRequest as PortRequest};
    for (wire, stored) in [
        ("leader", "leader"),
        ("worker", "worker"),
        ("engineer", "worker"),
        ("reviewer", "reviewer"),
        ("researcher", "researcher"),
        ("dispatcher", "dispatcher"),
    ] {
        let f = Fixture::new();
        let request = PortRequest {
            project_id: PROJECT.into(),
            role: wire.into(),
            actor: "human:test".into(),
            runtime: None,
            parent: None,
            model: None,
            effort: None,
            worktree: None,
            worktree_of: None,
            refs: vec![],
            options: vec![],
            no_create_worktree: true,
            purpose: None,
            name: Some("profile".into()),
            task_class: None,
        };
        let result = f
            .handles
            .spawn_agent(&request)
            .unwrap_or_else(|error| panic!("{wire}: {error:?}"));
        let V::Object(fields) = result else {
            panic!("invalid result")
        };
        assert_eq!(fields.get("role"), Some(&V::String(stored.into())));
        let Some(V::String(id)) = fields.get("id") else {
            panic!("missing id")
        };
        let V::Object(decoded) = f.handles.get_agent(id).unwrap() else {
            panic!("invalid decoded agent")
        };
        assert_eq!(decoded.get("role"), Some(&V::String(stored.into())));
    }
    let f = Fixture::new();
    for role in ["lead", "", "Engineer "] {
        let request = PortRequest {
            project_id: PROJECT.into(),
            role: role.into(),
            actor: "human:test".into(),
            runtime: None,
            parent: None,
            model: None,
            effort: None,
            worktree: None,
            worktree_of: None,
            refs: vec![],
            options: vec![],
            no_create_worktree: true,
            purpose: None,
            name: None,
            task_class: None,
        };
        let error = f.handles.spawn_agent(&request).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(reason(&error), Some(&V::String("role_invalid".into())));
    }
}

#[test]
fn leader_spawn_creates_no_worktree() {
    let f = Fixture::new();
    let mut request = f.request();
    request.role = AgentRole::Leader;
    request.name = Some("lead".into());
    let result = agent_lifecycle::spawn_agent(&f.lifecycle, &request).unwrap();
    assert!(result.agent.worktree.is_none());
    let row = f
        .state
        .project_store(PROJECT)
        .unwrap()
        .get("agents", &result.agent.id)
        .unwrap()
        .unwrap();
    assert_eq!(row.fields.get("worktree"), Some(&V::Null));
    assert!(
        !f.root.join("worktrees").exists(),
        "spawning a leader must not create a worktree"
    );
}

#[test]
fn api_route_is_refused_until_route_configuration_can_be_verified() {
    let f = Fixture::new();
    let mut request = f.request();
    request.runtime = Some("alpha.route".into());
    let error = agent_lifecycle::spawn_agent(&f.lifecycle, &request).unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(
        reason(&error),
        Some(&V::String("api_route_not_configured".into()))
    );
    assert!(
        !f.root
            .join("worktrees")
            .join(PROJECT)
            .join("worker")
            .exists()
    );
}

struct OptionRuntime;
impl PluginService for OptionRuntime {
    fn manifest_inventory(&self) -> Res<Vec<ManifestEntry>> {
        let mut entries = Ready.manifest_inventory()?;
        let runtime = entries
            .iter_mut()
            .find(|entry| entry.id == "vendor.cli")
            .unwrap();
        let V::Object(root) = &mut runtime.manifest else {
            unreachable!()
        };
        root.insert(
            "spec".into(),
            V::Object(
                [(
                    "transport".into(),
                    V::Object(
                        [
                            (
                                "option_flags".into(),
                                V::Object(
                                    [("contributor".into(), V::String("--contributor".into()))]
                                        .into(),
                                ),
                            ),
                            (
                                "option_defaults".into(),
                                V::Object([("contributor".into(), V::String("off".into()))].into()),
                            ),
                        ]
                        .into(),
                    ),
                )]
                .into(),
            ),
        );
        Ok(entries)
    }
    fn approve(&self, _: &str) -> Res<ManifestEntry> {
        unreachable!()
    }
    fn probe(&self, _: &str) -> Res<ProbeReport> {
        unreachable!()
    }
}

#[test]
fn runtime_options_use_saved_settings_and_explicit_overrides() {
    let f = Fixture::new();
    std::fs::write(
        f.root.join("context.json"),
        br#"{"runtimeOptions":{"vendor.cli":{"contributor":"on"}}}"#,
    )
    .unwrap();
    let clock = Arc::new(wefton_process::clock::NativeClock);
    let registry = Arc::new(agent_registry::agent_registry(
        f.state.clone(),
        clock.clone(),
    ));
    let lifecycle = agent_lifecycle::agent_lifecycle(
        f.state.clone(),
        f.projects.clone(),
        Arc::new(Catalog),
        Arc::new(OptionRuntime),
        registry,
        clock,
    );
    let saved = agent_lifecycle::spawn_agent(&lifecycle, &f.request()).unwrap();
    assert_eq!(
        saved
            .agent
            .options
            .as_ref()
            .unwrap()
            .get("contributor")
            .map(String::as_str),
        Some("on")
    );
    let mut explicit = f.request();
    explicit.name = Some("second".into());
    explicit.options = vec!["contributor=off".into()];
    let selected = agent_lifecycle::spawn_agent(&lifecycle, &explicit).unwrap();
    assert_eq!(
        selected
            .agent
            .options
            .as_ref()
            .unwrap()
            .get("contributor")
            .map(String::as_str),
        Some("off")
    );
}

#[test]
fn runtime_options_read_nested_setup_answers() {
    let f = Fixture::new();
    std::fs::write(
        f.root.join("context.json"),
        br#"{"answers":{"runtimeOptions":{"vendor.cli":{"contributor":"on"}}}}"#,
    )
    .unwrap();
    let clock = Arc::new(wefton_process::clock::NativeClock);
    let registry = Arc::new(agent_registry::agent_registry(
        f.state.clone(),
        clock.clone(),
    ));
    let lifecycle = agent_lifecycle::agent_lifecycle(
        f.state.clone(),
        f.projects.clone(),
        Arc::new(Catalog),
        Arc::new(OptionRuntime),
        registry,
        clock,
    );
    let saved = agent_lifecycle::spawn_agent(&lifecycle, &f.request()).unwrap();
    assert_eq!(
        saved
            .agent
            .options
            .as_ref()
            .unwrap()
            .get("contributor")
            .map(String::as_str),
        Some("on")
    );
}

fn open_sandboxed_project(f: &Fixture) -> String {
    let policy = V::Object(
        [(
            "sandbox".to_string(),
            V::Object([("mode".to_string(), V::String("workspace".into()))].into()),
        )]
        .into(),
    );
    let record = f
        .projects
        .open_project(
            "sandboxed",
            Some(f.repo.to_str().unwrap()),
            Some(policy),
            "human:test",
        )
        .unwrap();
    let stored = f.projects.get_project(&record.id).unwrap();
    assert!(
        matches!(&stored.policy, V::Object(p) if p.get("sandbox").is_some_and(|s| !matches!(s, V::Null))),
        "the project carries a sandbox policy"
    );
    record.id
}

#[test]
fn r5_sandboxed_project_worker_spawn_allowed() {
    let f = Fixture::new();
    let project = open_sandboxed_project(&f);
    let mut request = f.request();
    request.project_id = project.clone();
    let result = agent_lifecycle::spawn_agent(&f.lifecycle, &request).unwrap();
    assert_eq!(result.agent.project_id, project);
    assert!(Path::new(result.agent.worktree.as_deref().unwrap()).is_dir());
}

#[test]
fn r5_sandboxed_explicit_worktree_still_refused() {
    let f = Fixture::new();
    let project = open_sandboxed_project(&f);
    let mut request = f.request();
    request.project_id = project;
    request.worktree = Some(f.root.join("manual").to_str().unwrap().into());
    let err = agent_lifecycle::spawn_agent(&f.lifecycle, &request).unwrap_err();
    assert_eq!(err.code, ErrorCode::Unsupported);
    assert_eq!(
        reason(&err),
        Some(&V::String("mount_outside_approved".into()))
    );
    assert!(!f.root.join("manual").exists());
}

#[test]
#[rustfmt::skip]
fn researcher_spawn_has_no_worktree() {
    let f = Fixture::new();
    let mut request = f.request();
    request.role = AgentRole::Researcher;
    request.name = Some("researcher".into());
    let result = agent_lifecycle::spawn_agent(&f.lifecycle, &request).unwrap();
    assert!(result.agent.worktree.is_none());
    assert!(result.worktree.is_none());
    assert!(!f.root.join("worktrees").join(PROJECT).join("researcher").exists());
    request.name = Some("other".into());
    request.worktree = Some(f.root.join("explicit").to_string_lossy().into());
    let error = agent_lifecycle::spawn_agent(&f.lifecycle, &request).unwrap_err();
    assert_eq!(reason(&error), Some(&V::String("role_has_no_workspace".into())));
    let worker = agent_lifecycle::spawn_agent(&f.lifecycle, &f.request()).unwrap();
    assert!(worker.agent.worktree.is_some());
    assert!(f.root.join("worktrees").join(PROJECT).join("worker").is_dir());
}

#[test]
#[rustfmt::skip]
fn researcher_not_in_writer_conflicts() {
    let f = Fixture::new();
    let mut request = f.request();
    request.role = AgentRole::Researcher;
    request.name = Some("researcher".into());
    let agent = agent_lifecycle::spawn_agent(&f.lifecycle, &request).unwrap().agent;
    let path = f.root.join("worktrees").join(PROJECT).join("worker");
    f.state.project_store(PROJECT).unwrap().update("agents", &agent.id, None, &mut |row| {
        row.fields.insert("worktree".into(), V::String(path.to_string_lossy().into()));
        Ok(None)
    }).unwrap();
    let result = agent_lifecycle::spawn_agent(&f.lifecycle, &f.request()).unwrap();
    let normal = |path: &std::path::Path| -> Vec<String> {
        path.components()
            .filter_map(|component| match component {
                std::path::Component::Normal(name) => Some(name.to_string_lossy().into_owned()),
                _ => None,
            })
            .collect()
    };
    assert_eq!(
        normal(std::path::Path::new(result.agent.worktree.as_deref().unwrap())),
        normal(&path)
    );
}

#[test]
fn auto_worker_worktree_avoids_project_open_copy_at_same_leaf() {
    let f = Fixture::new();
    // Simulate the project-open private Git copy occupying the canonical
    // leaf for an agent named "worker" (worktrees/<proj>/worker): it is a
    // plain directory, not a git worktree of the repo.
    let occupied = f.root.join("worktrees").join(PROJECT).join("worker");
    std::fs::create_dir_all(&occupied).unwrap();
    std::fs::write(occupied.join("copy.txt"), b"copy\n").unwrap();
    let result = agent_lifecycle::spawn_agent(&f.lifecycle, &f.request()).unwrap();
    let worktree = std::path::PathBuf::from(result.agent.worktree.as_deref().unwrap());
    let normal = |path: &std::path::Path| -> Vec<String> {
        path.components()
            .filter_map(|component| match component {
                std::path::Component::Normal(name) => Some(name.to_string_lossy().into_owned()),
                _ => None,
            })
            .collect()
    };
    assert_ne!(
        normal(&worktree),
        normal(&occupied),
        "auto spawn must not claim the occupied leaf"
    );
    assert!(
        normal(&worktree).starts_with(&normal(&f.root.join("worktrees").join(PROJECT))),
        "auto worktree {} stays under worktrees/{PROJECT}",
        worktree.display()
    );
    assert!(
        worktree.join(".git").exists(),
        "auto worktree is a real git worktree: {}",
        worktree.display()
    );
    assert_eq!(
        std::fs::read(occupied.join("copy.txt")).unwrap(),
        b"copy\n",
        "the occupied copy is untouched"
    );
}

#[test]
fn auto_worker_worktree_under_worktrees_and_counted_in_status() {
    let f = Fixture::new();
    let result = agent_lifecycle::spawn_agent(&f.lifecycle, &f.request()).unwrap();
    let worktree = std::path::PathBuf::from(result.agent.worktree.as_deref().unwrap());
    let expected_parent = f.root.join("worktrees").join(PROJECT);
    let normal = |path: &std::path::Path| -> Vec<String> {
        path.components()
            .filter_map(|component| match component {
                std::path::Component::Normal(name) => Some(name.to_string_lossy().into_owned()),
                _ => None,
            })
            .collect()
    };
    assert!(
        normal(&worktree).starts_with(&normal(&expected_parent)),
        "auto worktree {} is under {}",
        worktree.display(),
        expected_parent.display()
    );
    assert_eq!(worktree.file_name().unwrap(), "worker");
    let report = wefton_host_state::storage_report::storage_report(
        &f.root,
        wefton_host_state::storage_report::WalkBudget::default(),
    );
    let before = report.stores[2].bytes;
    assert!(before > 0, "spawned worktree contributes bytes");
    std::fs::write(worktree.join("probe.bin"), vec![0u8; 12_345]).unwrap();
    let report = wefton_host_state::storage_report::storage_report(
        &f.root,
        wefton_host_state::storage_report::WalkBudget::default(),
    );
    assert_eq!(
        report.stores[2].bytes,
        before + 12_345,
        "status worktrees bytes grow by the known file"
    );
}

/// R8 seat spawn: the project record names a linked worktree, and spawning a worker still
/// creates its seat.
#[test]
fn worker_spawn_on_a_linked_worktree_project_creates_the_seat() {
    let f = Fixture::new();
    let linked = f.root.join("linked");
    git(
        &f.repo,
        &["worktree", "add", linked.to_str().unwrap(), "-b", "linked"],
    );
    assert!(linked.join(".git").is_file(), "a linked worktree");
    // The row the person's open would have stored for this linked worktree.
    let common = f.repo.join(".git").canonicalize().unwrap();
    let (dev, ino) = wefton_foundation::git_repo::VerifiedGitFolder::file_id(&common).unwrap();
    let stored = wefton_foundation::git_repo::VerifiedGitFolder::new(common, dev, ino);
    f.state
        .store()
        .update("projects", PROJECT, None, &mut |row| {
            row.fields
                .insert("repo".into(), V::String(linked.to_str().unwrap().into()));
            row.fields.insert(
                wefton_foundation::git_repo::VERIFIED_GIT_FOLDER_FIELD.into(),
                stored.json(),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    let result = agent_lifecycle::spawn_agent(&f.lifecycle, &f.request()).unwrap();
    let seat = Path::new(result.agent.worktree.as_deref().unwrap());
    assert!(seat.is_dir(), "the seat exists");
    assert!(seat.join(".git").exists(), "the seat is a checkout");
}

#[test]
fn explicit_uncatalogued_model_obeys_persisted_deny() {
    let f = Fixture::new();
    f.state
        .store()
        .insert(
            "model-policy",
            &InsertRecord {
                id: "policy".into(),
                fields: [
                    (
                        "revision".into(),
                        V::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1)),
                    ),
                    ("catalog".into(), V::Array(vec![])),
                    (
                        "assignments".into(),
                        V::Object([("leader".into(), V::Null)].into()),
                    ),
                    (
                        "denied_models".into(),
                        V::Array(vec![V::String("vendor.cli/model-onn".into())]),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    let mut request = f.request();
    request.model = Some("model-onn".into());
    let error = agent_lifecycle::spawn_agent(&f.lifecycle, &request).unwrap_err();
    assert_eq!(
        reason(&error),
        Some(&V::String("model_not_in_catalog".into()))
    );
    assert!(
        f.state
            .project_store(PROJECT)
            .unwrap()
            .list("agents", &|_| true)
            .unwrap()
            .is_empty()
    );
}

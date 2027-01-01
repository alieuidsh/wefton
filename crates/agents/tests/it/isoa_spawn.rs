#![allow(dead_code, unused_imports)]
use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use wefton_agents::{
    agent_lifecycle::{self, SpawnRequest},
    agent_registry::{
        self, AgentBrief, AgentListFilter, AgentListRow, AgentRecord, AgentRef, AgentStatus,
        CurrentTurn, ModelSelection, ModelSelectionSource,
    },
};
use wefton_contracts::proto_vocab::PluginState;
use wefton_feature_ports::{
    models::{CatalogEntry, CostPolicy, ModelService, ModelSyncSummary, RoutePolicy, SyncRequest},
    plugins::{ManifestEntry, PluginService, ProbeReport},
};
use wefton_foundation::core_error::{
    ErrorCode, JsonNumber, JsonValue, JsonValue as V, WeftonError,
};
use wefton_policy_rules::rbac::AgentRole;
use wefton_state_ports::store::{StatePorts, StoredRecord};
type Res<T> = Result<T, WeftonError>;
#[rustfmt::skip]
#[path = "isoa_support/fakes.rs"] mod fakes;
struct Projects;
impl wefton_feature_ports::projects::ProjectService for Projects {
    fn projects(
        &self,
    ) -> Result<
        Vec<wefton_feature_ports::projects::ProjectRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected port call")
    }
    fn worktrees(
        &self,
        _project_id: &str,
    ) -> Result<
        Vec<wefton_feature_ports::projects::WorktreeRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected port call")
    }
    fn select_environment(
        &self,
        _project_id: &str,
    ) -> Result<
        wefton_feature_ports::projects::EnvironmentSelection,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected port call")
    }
    fn set_sandbox(
        &self,
        _request: &wefton_feature_ports::projects::SandboxSetRequest,
        _mutate: Option<&mut wefton_feature_ports::projects::SandboxMutation>,
    ) -> Result<
        wefton_feature_ports::projects::ProjectSandbox,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected port call")
    }
    fn active_worktree_count(
        &self,
        _project_id: &str,
    ) -> Result<usize, wefton_foundation::core_error::WeftonError> {
        panic!("unexpected port call")
    }
    fn open_project(
        &self,
        _name: &str,
        _repo: Option<&str>,
        _policy: Option<wefton_foundation::core_error::JsonValue>,
        _actor: &str,
    ) -> Result<
        wefton_feature_ports::projects::ProjectRecord,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected port call")
    }
    fn get_project(
        &self,
        id: &str,
    ) -> Result<wefton_feature_ports::projects::ProjectRecord, WeftonError> {
        Ok(wefton_feature_ports::projects::ProjectRecord {
            id: id.into(),
            name: "project".into(),
            repo: None,
            policy: JsonValue::Null,
            created_at: UNIX_EPOCH,
        })
    }
    fn allocate_writer_worktree(
        &self,
        _: &str,
        path: &str,
        _: Option<&str>,
    ) -> Result<wefton_feature_ports::projects::WorktreeRecord, WeftonError> {
        Ok(wefton_feature_ports::projects::WorktreeRecord::new(
            path.into(),
            None,
            None,
        ))
    }
    fn effective_project_limits(
        &self,
        _project_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        panic!("unexpected port call")
    }
}

struct Ready;
impl PluginService for Ready {
    fn manifest_inventory(&self) -> Res<Vec<ManifestEntry>> {
        let normal = ManifestEntry {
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
        };
        let mut routed = normal.clone();
        routed.id = "alpha.route".into();
        routed.manifest = V::Object(
            [
                ("kind".into(), V::String("AgentRuntimePlugin".into())),
                (
                    "metadata".into(),
                    V::Object([("api_route".into(), V::Bool(true))].into()),
                ),
            ]
            .into(),
        );
        Ok(vec![routed, normal])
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

fn setup() -> (
    Arc<fakes::FakePorts>,
    agent_lifecycle::AgentLifecycle,
    SpawnRequest,
) {
    let ports = Arc::new(fakes::FakePorts::new());
    fakes::put_project(&ports, "proj-a", "project");
    let clock = Arc::new(fakes::FakeClock::new(1_700_000_000));
    let registry = Arc::new(agent_registry::agent_registry(ports.clone(), clock.clone()));
    let lifecycle = agent_lifecycle::agent_lifecycle(
        ports.clone(),
        Arc::new(Projects),
        Arc::new(Catalog),
        Arc::new(Ready),
        registry,
        clock,
    );
    let request = SpawnRequest {
        project_id: "proj-a".into(),
        role: AgentRole::Researcher,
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
        name: Some("researcher".into()),
    };
    (ports, lifecycle, request)
}
#[test]
fn pi_reviewer_preflight_rejects_missing_routes_even_for_a_named_model() {
    let (_, lifecycle, _) = setup();
    for model in [None, Some("missing")] {
        let error =
            agent_lifecycle::check_spawn_model(&lifecycle, "pi.pi", "reviewer", model, None)
                .expect_err("a reviewer needs a route before it can be spawned");
        assert_eq!(
            error.details.get("reason"),
            Some(&V::String("dispatch_no_model".into()))
        );
    }
}

#[test]
fn model_claim_spawns_no_agent() {
    let (_, lifecycle, mut request) = setup();
    request.actor = "model:atlas".into();
    assert!(agent_lifecycle::spawn_agent(&lifecycle, &request).is_err());
}

#[test]
fn researcher_spawn_has_no_worktree() {
    let (ports, lifecycle, mut request) = setup();
    let result = agent_lifecycle::spawn_agent(&lifecycle, &request).unwrap();
    assert!(result.agent.worktree.is_none());
    assert!(result.worktree.is_none());
    assert!(
        ports
            .project_store("proj-a")
            .unwrap()
            .get("agents", &result.agent.id)
            .unwrap()
            .unwrap()
            .fields
            .get("worktree")
            .is_none_or(|v| *v == JsonValue::Null)
    );
    // The spawn-time choice is recorded on the agent row for later
    // historical explanations.
    let recorded = ports
        .project_store("proj-a")
        .unwrap()
        .get("agents", &result.agent.id)
        .unwrap()
        .unwrap();
    let Some(JsonValue::Object(record)) = recorded.fields.get("choiceRecord") else {
        panic!("choice record recorded at spawn");
    };
    // This fixture assigns no catalog cell to the role, so the record
    // states that plainly instead of inventing a model.
    assert_eq!(
        record.get("reason"),
        Some(&JsonValue::String(
            "no catalog assignment recorded at spawn".into()
        ))
    );
    assert!(matches!(
        record.get("catalogHash"),
        Some(JsonValue::String(hash)) if !hash.is_empty()
    ));
    assert!(record.contains_key("recordedAt"));
    let path = std::env::temp_dir().join(format!("isoa-{}", std::process::id()));
    assert!(!path.exists());
    request.worktree = Some(path.to_string_lossy().into());
    assert_eq!(
        agent_lifecycle::spawn_agent(&lifecycle, &request)
            .unwrap_err()
            .details
            .get("reason"),
        Some(&JsonValue::String("role_has_no_workspace".into()))
    );
    request.role = AgentRole::Dispatcher;
    assert_eq!(
        agent_lifecycle::spawn_agent(&lifecycle, &request)
            .unwrap_err()
            .details
            .get("reason"),
        Some(&JsonValue::String("role_has_no_workspace".into()))
    );
    request.worktree = None;
    request.name = Some("dispatcher".into());
    assert!(
        agent_lifecycle::spawn_agent(&lifecycle, &request)
            .unwrap()
            .agent
            .worktree
            .is_none()
    );
    request.worktree = Some(path.to_string_lossy().into());
    request.role = AgentRole::Worker;
    request.name = Some("worker".into());
    let worker = agent_lifecycle::spawn_agent(&lifecycle, &request).unwrap();
    assert_eq!(worker.agent.worktree.as_deref(), path.to_str());
}
#[test]
fn researcher_not_in_writer_conflicts() {
    let (ports, lifecycle, mut request) = setup();
    let mut old = fakes::base_agent(
        "agent_11111111111111111111111111111111",
        "proj-a",
        1_700_000_000,
    );
    old.role = AgentRole::Researcher;
    old.worktree = Some("/old/worktree".into());
    fakes::put_agent(&ports, &old);
    request.role = AgentRole::Worker;
    request.name = Some("worker".into());
    request.worktree = old.worktree.clone();
    let worker = agent_lifecycle::spawn_agent(&lifecycle, &request).unwrap();
    assert_eq!(worker.agent.worktree, old.worktree);
}

#[test]
fn set_model_and_the_choice_record_show_the_same() {
    let (ports, lifecycle, mut request) = setup();
    request.model = Some("model-one".into());
    let agent = agent_lifecycle::spawn_agent(&lifecycle, &request)
        .unwrap()
        .agent;
    agent_lifecycle::set_agent_model(
        &lifecycle,
        &agent_lifecycle::SetModelRequest {
            agent: agent.id.clone(),
            model: Some("model-one".into()),
            route_default: false,
            effort: Some("high".into()),
            actor: "human:test".into(),
            project_id: Some("proj-a".into()),
        },
    )
    .unwrap();
    let row = ports
        .project_store("proj-a")
        .unwrap()
        .get("agents", &agent.id)
        .unwrap()
        .unwrap();
    let Some(JsonValue::Object(record)) = row.fields.get("choiceRecord") else {
        panic!("choice record");
    };
    assert_eq!(record.get("effort"), row.fields.get("effort"));
    assert_eq!(record.get("model"), row.fields.get("modelId"));
}

#[test]
fn set_model_takes_an_effort_alone_for_the_same_model() {
    let (ports, lifecycle, mut request) = setup();
    request.model = Some("model-one".into());
    let agent = agent_lifecycle::spawn_agent(&lifecycle, &request)
        .unwrap()
        .agent;
    let changed = agent_lifecycle::set_agent_model(
        &lifecycle,
        &agent_lifecycle::SetModelRequest {
            agent: agent.id.clone(),
            model: None,
            route_default: false,
            effort: Some("high".into()),
            actor: "human:test".into(),
            project_id: Some("proj-a".into()),
        },
    )
    .expect("the printed repair command works");
    // The store keeps the program's own id, not the display label.
    assert_eq!(changed.model_id.as_deref(), Some("model/1"));
    assert_eq!(changed.effort.as_deref(), Some("high"));
    let row = ports
        .project_store("proj-a")
        .unwrap()
        .get("agents", &agent.id)
        .unwrap()
        .unwrap();
    assert_eq!(
        row.fields.get("modelId"),
        Some(&JsonValue::String("model/1".into()))
    );
}

#[test]
fn spawn_accepts_names_in_any_language_and_keeps_ids_ascii() {
    // A Chinese agent name spawns; the id stays ASCII because it
    // is opaque, never derived from the name.
    for name in ["小工具", "worker-1", "r.e_v"] {
        let (_ports, lifecycle, mut request) = setup();
        request.name = Some(name.into());
        let agent = agent_lifecycle::spawn_agent(&lifecycle, &request)
            .unwrap_or_else(|error| panic!("{name} spawns: {error:?}"))
            .agent;
        assert!(
            agent.id.bytes().all(|b| b.is_ascii()),
            "id stays ASCII for {name}: {}",
            agent.id
        );
    }
}

#[test]
fn spawn_refuses_path_like_control_and_id_shaped_names() {
    // The name is never a path, never control characters, never
    // shaped like an id (so id-or-name stays unambiguous), and never
    // carries a space (dispatch labels and `--agent id-or-name` split
    // on it; `pmg38_worker_resume` pins `"bad id"` refused).
    let long = "x".repeat(65);
    for name in [
        "", "a/b", "a\\b", ".", "..", "a\0b", "a\nb", "a\tb", "bad id", &long,
    ] {
        let (_ports, lifecycle, mut request) = setup();
        request.name = Some(name.into());
        let error = agent_lifecycle::spawn_agent(&lifecycle, &request)
            .expect_err(&format!("{name:?} is refused"));
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("name_invalid".into())),
            "{name:?}"
        );
    }
    let (_ports, lifecycle, mut request) = setup();
    request.name = Some("x".repeat(64));
    assert!(
        agent_lifecycle::spawn_agent(&lifecycle, &request).is_ok(),
        "64 characters spawn"
    );
    let (_ports, lifecycle, mut request) = setup();
    request.name = Some("agent_ab12cd34".into());
    let error = agent_lifecycle::spawn_agent(&lifecycle, &request).expect_err("id-shaped refused");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("name_looks_like_id".into()))
    );
}

struct Multi;
impl PluginService for Multi {
    fn manifest_inventory(&self) -> Res<Vec<ManifestEntry>> {
        let base = Ready.manifest_inventory()?.remove(1);
        Ok(["github.copilot", "openai.codex"]
            .into_iter()
            .map(|id| {
                let mut e = base.clone();
                e.id = id.into();
                e
            })
            .collect())
    }
    fn approve(&self, _: &str) -> Res<ManifestEntry> {
        unreachable!()
    }
    fn probe(&self, _: &str) -> Res<ProbeReport> {
        unreachable!()
    }
}
/// The model list; `cell` is the policy's reviewer model for the runtime
/// that serves many makers' models.
struct MultiCatalog {
    cell: Option<&'static str>,
}
impl ModelService for MultiCatalog {
    fn catalog(&self) -> Res<Vec<CatalogEntry>> {
        Catalog.catalog()
    }
    fn spawn_model_policy(&self) -> Res<wefton_feature_ports::models::SpawnModelPolicy> {
        let row = |runtime: &str, model: &str| wefton_feature_ports::models::SpawnCatalogEntry {
            model: model.into(),
            runtime: runtime.into(),
            cli_id: None,
            efforts: vec!["high".into()],
            tier: None,
        };
        Ok(wefton_feature_ports::models::SpawnModelPolicy {
            catalog: vec![
                row("github.copilot", "claude-opus-5-5"),
                row("github.copilot", "gpt-6.1-terra"),
                row("openai.codex", "gpt-6.1-terra"),
            ],
            assignments: self
                .cell
                .map(|model| {
                    let cell = wefton_feature_ports::models::SpawnAssignment {
                        model: model.into(),
                        effort: None,
                    };
                    (
                        "github.copilot".to_owned(),
                        BTreeMap::from([("reviewer".to_owned(), cell)]),
                    )
                })
                .into_iter()
                .collect(),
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

/// A worker spawned on `worker` (runtime, model), then a reviewer of its
/// work. `ran` is the model a recorded run of the worker used.
fn reviewer_of(
    worker: (&str, Option<&str>),
    ran: Option<&str>,
    cell: Option<&'static str>,
    runtime: Option<&str>,
    model: Option<&str>,
) -> Result<agent_lifecycle::SpawnResult, wefton_foundation::core_error::WeftonError> {
    let ports = Arc::new(fakes::FakePorts::new());
    fakes::put_project(&ports, "proj-a", "project");
    let clock = Arc::new(fakes::FakeClock::new(1_700_000_000));
    let registry = Arc::new(agent_registry::agent_registry(ports.clone(), clock.clone()));
    let lifecycle = agent_lifecycle::agent_lifecycle(
        ports.clone(),
        Arc::new(Projects),
        Arc::new(MultiCatalog { cell }),
        Arc::new(Multi),
        registry,
        clock,
    );
    let (_, _, mut request) = setup();
    request.role = AgentRole::Worker;
    request.runtime = Some(worker.0.into());
    request.model = worker.1.map(Into::into);
    request.name = Some("worker".into());
    let tree = std::env::temp_dir().join(format!("reviewer-of-{}", std::process::id()));
    request.worktree = Some(tree.to_string_lossy().into());
    let author = agent_lifecycle::spawn_agent(&lifecycle, &request)?;
    if let Some(ran) = ran {
        let text = |value: &str| V::String(value.into());
        ports
            .project_store("proj-a")
            .unwrap()
            .insert(
                "host-run-records",
                &wefton_state_ports::store::InsertRecord {
                    id: "run-record-1".into(),
                    fields: [
                        ("agentId".into(), text(&author.agent.id)),
                        ("model".into(), text(ran)),
                        ("at".into(), text("2024-01-01T00:00:00Z")),
                    ]
                    .into(),
                },
            )
            .unwrap();
    }
    request.role = AgentRole::Reviewer;
    request.runtime = runtime.map(Into::into);
    request.model = model.map(Into::into);
    request.name = Some("reviewer".into());
    request.worktree = None;
    request.worktree_of = Some(author.agent.id.clone());
    agent_lifecycle::spawn_agent(&lifecycle, &request)
}

#[test]
fn reviewer_starts_with_the_model_it_was_judged_by() {
    if cfg!(windows) {
        let error = reviewer_of(
            ("openai.codex", None),
            None,
            Some("claude-opus-5-5"),
            None,
            None,
        )
        .expect_err("runtime role refused on Windows");
        assert_eq!(
            error.details.get("reason"),
            Some(&V::String("runtime_role_unconfirmed".into()))
        );
        return;
    }
    use agent_registry::ModelSelectionSource as Source;
    let codex = ("openai.codex", None);
    // No policy model: the many-maker runtime would start on its own
    // default, so it is not taken for another maker.
    let result = reviewer_of(codex, None, None, None, None).unwrap();
    assert_eq!(result.agent.runtime_plugin_id, "openai.codex");
    let note = result.note.expect("note");
    assert!(note.contains("candidate github.copilot"), "{note}");
    assert!(!note.contains("a different vendor"), "{note}");
    // With one, the seat is started with it, recorded as the policy's.
    let result = reviewer_of(codex, None, Some("claude-opus-5-5"), None, None).unwrap();
    assert_eq!(result.agent.runtime_plugin_id, "github.copilot");
    assert_eq!(result.agent.model_id.as_deref(), Some("claude-opus-5-5"));
    assert_eq!(result.agent.model_selection.model, Source::Cell);
    // An asked model of the author's maker is not another maker, with or
    // without a written runtime.
    for runtime in [None, Some("github.copilot")] {
        let result = reviewer_of(
            codex,
            None,
            Some("claude-opus-5-5"),
            runtime,
            Some("gpt-6.1-terra"),
        )
        .unwrap();
        assert_eq!(result.agent.model_id.as_deref(), Some("gpt-6.1-terra"));
        assert_eq!(result.agent.model_selection.model, Source::Explicit);
        let note = result.note.expect("note");
        assert!(!note.contains("a different vendor"), "{note}");
        assert!(note.contains("shares it"), "{note}");
    }
}

#[test]
fn the_author_is_judged_by_the_recorded_run() {
    if cfg!(windows) {
        let error = reviewer_of(
            ("github.copilot", Some("claude-opus-5-5")),
            None,
            Some("claude-opus-5-5"),
            None,
            None,
        )
        .expect_err("runtime role refused on Windows");
        assert_eq!(
            error.details.get("reason"),
            Some(&V::String("runtime_role_unconfirmed".into()))
        );
        return;
    }
    let worker = ("github.copilot", Some("claude-opus-5-5"));
    let cell = Some("claude-opus-5-5");
    // The seat says Claude: a Claude reviewer is the same maker.
    let result = reviewer_of(worker, None, cell, None, None).unwrap();
    assert_eq!(result.agent.runtime_plugin_id, "openai.codex");
    // The work was really done with a GPT model: now it is another one.
    let result = reviewer_of(worker, Some("gpt-6.1-terra"), cell, None, None).unwrap();
    assert_eq!(result.agent.runtime_plugin_id, "github.copilot");
    assert_eq!(result.agent.model_id.as_deref(), Some("claude-opus-5-5"));
}

/// Every runtime of the signed list: without a written, stored or policy
/// model the plan passes none, so the judgement is on the runtime alone;
/// with a policy model the seat holds the very model that was judged.
#[test]
fn judged_and_stored_launch_agree_for_every_signed_runtime() {
    if cfg!(windows) {
        let error = reviewer_of(
            ("openai.codex", None),
            None,
            Some("claude-opus-5-5"),
            Some("github.copilot"),
            None,
        )
        .expect_err("runtime role refused on Windows");
        assert_eq!(
            error.details.get("reason"),
            Some(&V::String("runtime_role_unconfirmed".into()))
        );
        return;
    }
    use wefton_contracts::runtime_list::vendor::{Vendor, vendor_of_runtime_model};
    use wefton_feature_ports::launch_judge::plan;
    let policy = MultiCatalog {
        cell: Some("claude-opus-5-5"),
    }
    .spawn_model_policy()
    .unwrap();
    for runtime in [
        "openai.codex",
        "anthropic.claude",
        "google.gemini",
        "google.agy",
        "meta.muse",
        "github.copilot",
        "xai.grok",
        "pi.pi",
    ] {
        let judged = plan(Some(&policy), runtime, "reviewer", None, None, None);
        assert_eq!(
            judged.model.is_some(),
            runtime == "github.copilot",
            "{runtime}"
        );
        let same = !Vendor::differs(&judged.vendor(), &vendor_of_runtime_model(runtime, ""));
        assert!(same || judged.model.is_some(), "{runtime}");
    }
    let result = reviewer_of(
        ("openai.codex", None),
        None,
        Some("claude-opus-5-5"),
        Some("github.copilot"),
        None,
    )
    .unwrap();
    let judged = plan(
        Some(&policy),
        "github.copilot",
        "reviewer",
        None,
        None,
        None,
    );
    assert_eq!(result.agent.model_id, judged.model);
    assert!(result.note.is_none(), "{:?}", result.note);
}

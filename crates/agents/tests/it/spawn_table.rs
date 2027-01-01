#![allow(dead_code, unused_imports)]
//! One start function: whatever `agent spawn` accepts can start. Table
//! test over ALL native runtimes and their models and efforts: each
//! combination spawn accepts must be one the launch serves, and defaults
//! that the launch needs (Codex effort, the shipped fallbacks) are
//! filled.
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
#[path = "isoa_support/fakes.rs"]
mod fakes;

const NATIVES: [&str; 7] = [
    "openai.codex",
    "meta.muse",
    "xai.grok",
    "github.copilot",
    "google.agy",
    "pi.pi",
    "cursor.cursor",
];

fn entry(
    runtime: &str,
    model: &str,
    cli_id: &str,
    efforts: &[&str],
) -> wefton_feature_ports::models::SpawnCatalogEntry {
    wefton_feature_ports::models::SpawnCatalogEntry {
        model: model.into(),
        runtime: runtime.into(),
        cli_id: Some(cli_id.into()),
        efforts: efforts.iter().map(|e| (*e).to_string()).collect(),
        tier: None,
    }
}

struct Catalog {
    old: bool,
}
impl ModelService for Catalog {
    fn catalog_is_old(&self) -> bool {
        self.old
    }
    fn catalog(&self) -> Res<Vec<CatalogEntry>> {
        Ok(Vec::new())
    }
    fn spawn_model_policy(&self) -> Res<wefton_feature_ports::models::SpawnModelPolicy> {
        // Short cli keys, as real sync writes them (last plugin-id segment).
        Ok(wefton_feature_ports::models::SpawnModelPolicy {
            catalog: vec![
                entry(
                    "codex",
                    "gpt 6.1 terra",
                    "gpt-6.1-terra",
                    &["low", "medium", "high"],
                ),
                entry("codex", "gpt 6 luna", "gpt-6-luna", &["high"]),
                entry(
                    "muse",
                    "muse-wonder-1.0",
                    "muse-wonder-1.0",
                    &["none", "minimal", "low", "medium", "high"],
                ),
                entry(
                    "muse",
                    "muse-spark-1.3",
                    "muse-spark-1.3",
                    &["none", "minimal", "low", "medium", "high"],
                ),
                entry("grok", "grok-4", "grok-4", &["medium"]),
                entry("grok", "grok-bare", "grok-bare", &[]),
                entry("copilot", "copilot-x", "copilot-x", &["medium"]),
                entry(
                    "agy",
                    "antigravity-default",
                    "antigravity-default",
                    &["high"],
                ),
                entry("pi", "pi-model", "pi-model", &["high"]),
                entry("cursor", "auto", "auto", &["medium"]),
            ],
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

struct Ready;
impl PluginService for Ready {
    fn manifest_inventory(&self) -> Res<Vec<ManifestEntry>> {
        Ok(NATIVES
            .iter()
            .map(|id| ManifestEntry {
                id: (*id).into(),
                state: PluginState::Ready,
                path: None,
                plugin_version: "1".into(),
                digest: "digest".into(),
                command: None,
                serve: false,
                report_tested_at: None,
                report_status: None,
                fixture: true,
                manifest: V::Object(
                    [("kind".into(), V::String("AgentRuntimePlugin".into()))].into(),
                ),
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

struct Projects;
impl wefton_feature_ports::projects::ProjectService for Projects {
    fn projects(&self) -> Res<Vec<wefton_feature_ports::projects::ProjectRecord>> {
        panic!("unexpected port call")
    }
    fn worktrees(
        &self,
        _project_id: &str,
    ) -> Res<Vec<wefton_feature_ports::projects::WorktreeRecord>> {
        panic!("unexpected port call")
    }
    fn select_environment(
        &self,
        _project_id: &str,
    ) -> Res<wefton_feature_ports::projects::EnvironmentSelection> {
        panic!("unexpected port call")
    }
    fn set_sandbox(
        &self,
        _request: &wefton_feature_ports::projects::SandboxSetRequest,
        _mutate: Option<&mut wefton_feature_ports::projects::SandboxMutation>,
    ) -> Res<wefton_feature_ports::projects::ProjectSandbox> {
        panic!("unexpected port call")
    }
    fn active_worktree_count(&self, _project_id: &str) -> Res<usize> {
        panic!("unexpected port call")
    }
    fn open_project(
        &self,
        _name: &str,
        _repo: Option<&str>,
        _policy: Option<V>,
        _actor: &str,
    ) -> Res<wefton_feature_ports::projects::ProjectRecord> {
        panic!("unexpected port call")
    }
    fn get_project(&self, id: &str) -> Res<wefton_feature_ports::projects::ProjectRecord> {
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
    ) -> Res<wefton_feature_ports::projects::WorktreeRecord> {
        Ok(wefton_feature_ports::projects::WorktreeRecord::new(
            path.into(),
            None,
            None,
        ))
    }
    fn effective_project_limits(&self, _project_id: &str) -> Res<V> {
        panic!("unexpected port call")
    }
}

fn lifecycle() -> agent_lifecycle::AgentLifecycle {
    lifecycle_with_catalog(false)
}

fn lifecycle_with_catalog(old: bool) -> agent_lifecycle::AgentLifecycle {
    let ports = Arc::new(fakes::FakePorts::new());
    fakes::put_project(&ports, "proj-a", "project");
    let clock = Arc::new(fakes::FakeClock::new(1_700_000_000));
    let registry = Arc::new(agent_registry::agent_registry(ports.clone(), clock.clone()));
    agent_lifecycle::agent_lifecycle(
        ports,
        Arc::new(Projects),
        Arc::new(Catalog { old }),
        Arc::new(Ready),
        registry,
        clock,
    )
}

fn check(
    lifecycle: &agent_lifecycle::AgentLifecycle,
    runtime: &str,
    model: Option<&str>,
    effort: Option<&str>,
) -> Result<(), WeftonError> {
    agent_lifecycle::check_spawn_model(lifecycle, runtime, "worker", model, effort)
}

/// Every native runtime times representative models times efforts:
/// spawn accepts exactly the combinations the launch serves.
#[test]
fn spawn_accepts_exactly_what_the_launch_serves() {
    let lifecycle = lifecycle();
    // (runtime, model, effort, accepted)
    let agy_ok = cfg!(target_os = "linux");
    let rows: &[(&str, Option<&str>, Option<&str>, bool)] = &[
        // Codex: any catalog model, any listed effort; effort is filled
        // when unnamed, never refused.
        ("openai.codex", Some("gpt 6.1 terra"), Some("high"), true),
        ("openai.codex", Some("gpt 6.1 terra"), None, true),
        ("openai.codex", Some("gpt 6 luna"), Some("high"), true),
        ("openai.codex", Some("gpt 6.1 terra"), Some("bogus"), false),
        ("openai.codex", Some("withdrawn-model"), Some("high"), false),
        // Muse serves every catalog row and every level the row
        // offers (the fixture rows list five levels); anything else is
        // refused with what the row takes.
        ("meta.muse", Some("muse-spark-1.3"), Some("high"), true),
        ("meta.muse", Some("muse-wonder-1.0"), Some("high"), true),
        ("meta.muse", Some("muse-spark-1.3"), Some("low"), true),
        ("meta.muse", Some("muse-spark-1.3"), Some("ultra"), false),
        ("meta.muse", Some("muse-spark-1.3"), None, true),
        // Effort-optional runtimes start unnamed. A stored probe
        // level is served (the row's list replaces the manifest's
        // empty one); a model without a list keeps the manifest,
        // which offers Grok no level at all.
        ("xai.grok", Some("grok-4"), None, true),
        ("xai.grok", Some("grok-4"), Some("medium"), true),
        ("xai.grok", Some("grok-bare"), None, true),
        ("xai.grok", Some("grok-bare"), Some("medium"), false),
        ("github.copilot", Some("copilot-x"), None, true),
        // pi launches on Linux, on the model that is the name of a route.
        ("pi.pi", Some("pi-model"), None, cfg!(target_os = "linux")),
        (
            "pi.pi",
            Some("pi-model"),
            Some("high"),
            cfg!(target_os = "linux"),
        ),
        // No launch in this release: never accepted.
        ("cursor.cursor", Some("auto"), Some("medium"), false),
        (
            "google.agy",
            Some("antigravity-default"),
            Some("high"),
            agy_ok,
        ),
        // The fixture row offers high only: another level is refused
        // where the launch runs at all (Linux-only runtime).
        (
            "google.agy",
            Some("antigravity-default"),
            Some("low"),
            false,
        ),
    ];
    for (runtime, model, effort, accepted) in rows {
        let outcome = check(&lifecycle, runtime, *model, *effort);
        // These worker runtimes are not admitted by the Windows role records.
        let accepted = *accepted
            && !(cfg!(windows) && matches!(*runtime, "meta.muse" | "xai.grok" | "github.copilot"));
        assert_eq!(
            outcome.is_ok(),
            accepted,
            "runtime={runtime} model={model:?} effort={effort:?}: {outcome:?}"
        );
        // The one function agrees with the spawn check in every row:
        // same verdict, and the same reason when refused.
        let table = table_rows();
        let direct =
            wefton_contracts::launch_answer::answer(&wefton_contracts::launch_answer::StartQuery {
                runtime,
                role: "worker",
                os: std::env::consts::OS,
                model: *model,
                effort: *effort,
                network: None,
                machine: wefton_contracts::launch_answer::MachineFacts {
                    program_admitted: Some(true),
                    ..Default::default()
                },
                catalog: &table,
                acp: wefton_contracts::acp_live_facts::acp_input_for(
                    std::env::consts::OS,
                    runtime,
                    None,
                    &table,
                    *model,
                ),
                agent: None,
            });
        match (&outcome, &direct) {
            (Ok(_), wefton_contracts::launch_answer::StartAnswer::Launch(plan)) => {
                if *runtime == "pi.pi" {
                    assert_eq!(plan.effort.as_deref(), *effort);
                }
            }
            (Err(error), wefton_contracts::launch_answer::StartAnswer::Refused(refusal)) => {
                // Spawn keeps its own name for a model its list lacks.
                let reason = match refusal.reason {
                    "model_unknown" => "model_not_in_catalog",
                    other => other,
                };
                assert_eq!(
                    error.details.get("reason"),
                    Some(&JsonValue::String(reason.to_string())),
                    "runtime={runtime} model={model:?} effort={effort:?}"
                );
            }
            _ => panic!(
                "runtime={runtime} model={model:?} effort={effort:?}: spawn says {outcome:?}, answer says {direct:?}"
            ),
        }
    }
}

/// The fixture catalog as start rows: same models, ids and efforts.
fn table_rows() -> Vec<wefton_contracts::launch_answer::CatalogRow> {
    use wefton_contracts::launch_answer::CatalogRow;
    [
        (
            "codex",
            "gpt 6.1 terra",
            "gpt-6.1-terra",
            &["low", "medium", "high"][..],
        ),
        ("codex", "gpt 6 luna", "gpt-6-luna", &["high"][..]),
        (
            "muse",
            "muse-wonder-1.0",
            "muse-wonder-1.0",
            &["none", "minimal", "low", "medium", "high"][..],
        ),
        (
            "muse",
            "muse-spark-1.3",
            "muse-spark-1.3",
            &["none", "minimal", "low", "medium", "high"][..],
        ),
        ("grok", "grok-4", "grok-4", &["medium"][..]),
        ("grok", "grok-bare", "grok-bare", &[][..]),
        ("copilot", "copilot-x", "copilot-x", &["medium"][..]),
        (
            "agy",
            "antigravity-default",
            "antigravity-default",
            &["high"][..],
        ),
        ("pi", "pi-model", "pi-model", &["high"][..]),
        ("cursor", "auto", "auto", &["medium"][..]),
    ]
    .into_iter()
    .map(|(namespace, model, cli_id, efforts)| CatalogRow {
        model: model.to_owned(),
        cli_id: Some(cli_id.to_owned()),
        efforts: efforts.iter().map(|level| (*level).to_owned()).collect(),
        namespace: namespace.to_owned(),
    })
    .collect()
}

fn spawn_request(runtime: &str, model: Option<&str>, effort: Option<&str>) -> SpawnRequest {
    SpawnRequest {
        project_id: "proj-a".into(),
        // The table proves model/effort truth as the startable worker
        // role (researcher is not a startable role on muse/agy).
        role: AgentRole::Worker,
        actor: "human:test".into(),
        runtime: Some(runtime.into()),
        parent: None,
        model: model.map(str::to_string),
        effort: effort.map(str::to_string),
        worktree: None,
        worktree_of: None,
        refs: vec![],
        options: vec![],
        // The table proves model/effort truth, not worktrees.
        no_create_worktree: true,
        purpose: None,
        name: Some(format!("r-{}", runtime.replace('.', "-"))),
    }
}

/// A Codex agent spawned with a model and without an effort starts,
/// and the level stays unnamed: no catalog row fills the missing half.
#[test]
fn spawn_leaves_codex_effort_unnamed() {
    let lifecycle = lifecycle();
    let request = spawn_request("openai.codex", Some("gpt 6.1 terra"), None);
    let spawned = agent_lifecycle::spawn_agent(&lifecycle, &request).expect("spawn accepts");
    assert_eq!(spawned.agent.effort, None);
}

/// A Muse agent spawned with a model and without an effort starts on
/// Linux, and the level stays unnamed: the vendor default decides.
#[test]
fn spawn_leaves_muse_effort_unnamed_on_linux() {
    if !cfg!(target_os = "linux") {
        return;
    }
    let lifecycle = lifecycle();
    let request = spawn_request("meta.muse", Some("muse-spark-1.3"), None);
    let spawned = agent_lifecycle::spawn_agent(&lifecycle, &request).expect("spawn accepts");
    assert_eq!(spawned.agent.effort, None);
}

#[test]
fn spawn_reports_gone_model_before_conflicting_embedded_effort() {
    let lifecycle = lifecycle();
    let request = spawn_request(
        "xai.grok",
        Some("withdrawn[reasoning_effort=low]"),
        Some("high"),
    );
    let error = agent_lifecycle::spawn_agent(&lifecycle, &request).expect_err("model is gone");
    assert_eq!(
        error.details.get("reason"),
        Some(&V::String("model_not_in_catalog".into())),
        "{error:?}"
    );
    let valid = spawn_request(
        "xai.grok",
        Some("grok-4[reasoning_effort=low]"),
        Some("high"),
    );
    let error = agent_lifecycle::spawn_agent(&lifecycle, &valid).expect_err("levels conflict");
    assert_eq!(
        error.details.get("reason"),
        Some(&V::String("effort_not_supported".into()))
    );
}

#[test]
fn stale_catalog_warning_reaches_single_and_batch_spawn_results() {
    let lifecycle = lifecycle_with_catalog(true);
    let request = spawn_request("openai.codex", Some("new-model"), None);
    let spawned = agent_lifecycle::spawn_agent(&lifecycle, &request).unwrap();
    assert_eq!(spawned.warnings.len(), 1);
    assert!(spawned.warnings[0].contains("model list is out of date"));
    let entry = V::Object(
        [
            ("projectId".into(), V::String("proj-a".into())),
            ("actor".into(), V::String("human:test".into())),
            ("name".into(), V::String("batch-worker".into())),
            ("role".into(), V::String("worker".into())),
            ("runtime".into(), V::String("openai.codex".into())),
            ("model".into(), V::String("new-model".into())),
            ("noCreateWorktree".into(), V::Bool(true)),
        ]
        .into(),
    );
    let batch =
        agent_lifecycle::spawn_batch(&lifecycle, &V::Array(vec![entry.clone(), entry])).unwrap();
    assert_eq!(batch.counts.created, 1, "{batch:?}");
    assert_eq!(batch.counts.skipped, 1, "{batch:?}");
    for row in batch.results {
        assert_eq!(row.warnings, spawned.warnings);
    }
}

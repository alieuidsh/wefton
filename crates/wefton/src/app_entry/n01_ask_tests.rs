#![allow(dead_code, unused_imports, clippy::duplicate_mod)]

#[path = "../../../lifecycle/tests/it/u_c4_n01_og_lifecycle_support/mod.rs"]
mod ports;

#[path = "n01_ask_printed_tests.rs"]
mod printed;

use super::n01_agent::dispatch_with_choice as dispatch_spawn_with_choice;
use super::n01_ask::{AskChoices, dispatch, dispatch_with_choice};
use crate::app_entry::dispatch_choice::ChoiceInputs;
use std::{collections::BTreeMap, path::Path, sync::Arc, time::Duration};
use wefton_agents::agent_registry;
use wefton_contracts::proto_vocab::PluginState;
use wefton_feature_ports::{
    agents::{AgentService, SpawnRequest},
    commands::GlobalContext,
    compose::{self, BoundService, ServiceSlot},
    models::{
        CatalogEntry, CostPolicy, ModelService, ModelSyncSummary, RoutePolicy, SpawnAssignment,
        SpawnCatalogEntry, SpawnModelPolicy, SyncRequest,
    },
    plugins::{ManifestEntry, PluginService, ProbeReport},
    sessions::AskRequest,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue as V, WeftonError};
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
    _temp: tempfile::TempDir,
    _graph: compose::ServiceGraph,
    state: Arc<wefton_storage::st_store::StorageStatePorts>,
    handles: Arc<compose::ServiceHandles>,
    context: GlobalContext,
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
        Self {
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

    fn spawn_with_first_ask(&self) -> (String, String, String) {
        let lead = self.spawn("lead");
        let agent = self.spawn("worker");
        let began = self
            .handles
            .begin_ask(&AskRequest {
                routing: None,
                agent: agent.clone(),
                text: "write the report".into(),
                actor: "human:test".into(),
                project_id: Some(PROJECT.into()),
                from: Some(lead.clone()),
                request_id: Some("req-first".into()),
                task: None,
                task_assign: true,
                task_tier: None,
                write: true,
                model: None,
                effort: None,
                named_choice: Default::default(),
                timeout_min: None,
                context: None,
                ignore_quota: false,
                kind: None,
                // Declare the report scope so the task carries known write
                // paths: a later ask is refused while a live task's write
                // set is unknown.
                files: vec!["report.md".into()],
            })
            .expect("first ask");
        (agent, field(&began, "taskId"), lead)
    }

    fn rows(&self, collection: &str) -> Vec<StoredRecord> {
        self.state
            .project_store(PROJECT)
            .unwrap()
            .list(collection, &|_| true)
            .unwrap()
    }

    fn run(&self, args: &[&str]) -> Result<(i32, Vec<String>), WeftonError> {
        let argv: Vec<String> = args.iter().map(|a| (*a).to_string()).collect();
        let mut lines = Vec::new();
        let code = dispatch(&argv, &self.context, self.handles.as_ref(), &mut |l| {
            lines.push(l)
        })?;
        Ok((code, lines))
    }

    fn run_choice(
        &self,
        args: &[&str],
        choice: &ChoiceInputs,
    ) -> Result<(i32, Vec<String>), WeftonError> {
        let argv: Vec<String> = args.iter().map(|a| (*a).to_string()).collect();
        let mut lines = Vec::new();
        let code = dispatch_with_choice(
            &argv,
            &self.context,
            self.handles.as_ref(),
            None,
            AskChoices::Provided(choice),
            &mut |l| lines.push(l),
        )?;
        Ok((code, lines))
    }
}

fn choice_inputs(assignments: BTreeMap<String, BTreeMap<String, SpawnAssignment>>) -> ChoiceInputs {
    ChoiceInputs {
        policy: SpawnModelPolicy {
            // One function: flags resolve against catalog rows the
            // launch serves, so sources stay the tests' subject.
            catalog: vec![
                SpawnCatalogEntry {
                    model: "model-one".into(),
                    runtime: "openai.codex".into(),
                    cli_id: None,
                    efforts: vec!["high".into()],
                    tier: None,
                },
                SpawnCatalogEntry {
                    model: "model-flag".into(),
                    runtime: "openai.codex".into(),
                    cli_id: None,
                    efforts: vec!["turbo".into()],
                    tier: None,
                },
            ],
            assignments,
        },
        ready: vec!["openai.codex".into()],
        admissions: Default::default(),
    }
}

fn worker_assignment(
    model: &str,
    effort: &str,
) -> BTreeMap<String, BTreeMap<String, SpawnAssignment>> {
    BTreeMap::from([(
        "openai.codex".into(),
        BTreeMap::from([(
            "worker".into(),
            SpawnAssignment {
                model: model.into(),
                effort: Some(effort.into()),
            },
        )]),
    )])
}

fn stored_run(fixture: &Fixture, run_id: &str) -> StoredRecord {
    fixture
        .rows("runs")
        .into_iter()
        .find(|row| text(row, "runId").as_deref() == Some(run_id))
        .unwrap_or_else(|| panic!("stored run {run_id}"))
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

fn field(value: &V, key: &str) -> String {
    match value {
        V::Object(fields) => match fields.get(key) {
            Some(V::String(text)) => text.clone(),
            other => panic!("{key}: {other:?}"),
        },
        other => panic!("not an object: {other:?}"),
    }
}

fn ask_args<'a>(agent: &'a str, task: &'a str, lead: &'a str, extra: &[&'a str]) -> Vec<&'a str> {
    let mut args = vec![
        "--project",
        PROJECT,
        "--actor",
        "human:test",
        "--agent",
        agent,
        "--task",
        task,
        "--from",
        lead,
    ];
    args.extend_from_slice(extra);
    args
}

fn parsed(line: &str) -> serde_json::Value {
    serde_json::from_str(line).expect("one JSON line")
}

#[test]
fn ask_queues_second_request_real_store() {
    let f = Fixture::new();
    let (agent, task, lead) = f.spawn_with_first_ask();
    let messages = f.rows("messages");
    let runs = f.rows("runs");
    assert_eq!(
        (messages.len(), runs.len(), f.rows("tasks").len()),
        (1, 1, 1)
    );

    let (code, lines) = f
        .run(&ask_args(
            &agent,
            &task,
            &lead,
            &["--request-id", "req-second"],
        ))
        .expect("ask");
    assert_eq!(code, 0);
    assert_eq!(lines.len(), 1, "one JSON line");
    let out = parsed(&lines[0]);
    assert_eq!(out["agentId"], agent.as_str());
    assert_eq!(out["taskId"], task.as_str(), "the existing task");
    assert_eq!(out["requestId"], "req-second");
    let run_id = out["runId"].as_str().expect("runId").to_string();
    assert!(!run_id.is_empty());
    assert!(
        runs.iter()
            .all(|row| text(row, "runId").as_deref() != Some(run_id.as_str())),
        "a new run, not the first one"
    );

    assert_eq!(f.rows("tasks").len(), 1, "no task created");
    let after = f.rows("messages");
    assert_eq!(after.len(), 2, "one new message");
    let new: Vec<_> = after
        .iter()
        .filter(|m| !messages.iter().any(|old| old.id == m.id))
        .collect();
    assert_eq!(new.len(), 1);
    assert_eq!(text(new[0], "to").as_deref(), Some(agent.as_str()));
    assert_eq!(text(new[0], "task_id").as_deref(), Some(task.as_str()));
    assert_eq!(
        text(new[0], "idempotency_key").as_deref(),
        Some(format!("ask:{PROJECT}:req-second").as_str())
    );

    let runs_after = f.rows("runs");
    assert_eq!(runs_after.len(), 2);
    let fresh = runs_after
        .iter()
        .find(|r| text(r, "runId").as_deref() == Some(run_id.as_str()))
        .expect("new run");
    assert_eq!(text(fresh, "status").as_deref(), Some("queued"));
    assert_eq!(text(fresh, "actor").as_deref(), Some("human:test"));
}

#[test]
fn ask_as_a_model_claim_is_refused() {
    let f = Fixture::new();
    let (agent, task, lead) = f.spawn_with_first_ask();
    let messages = f.rows("messages");
    let runs = f.rows("runs");
    let args = ask_args(&agent, &task, &lead, &["--request-id", "model-1"]);
    let args: Vec<&str> = args
        .into_iter()
        .map(|word| {
            if word == "human:test" {
                "model:atlas"
            } else {
                word
            }
        })
        .collect();
    let error = f.run(&args).expect_err("a bare model claim asks nothing");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(f.rows("messages"), messages, "nothing written");
    assert_eq!(f.rows("runs"), runs, "nothing written");
}

#[test]
fn ask_without_request_id_makes_a_fresh_one() {
    let f = Fixture::new();
    let (agent, task, lead) = f.spawn_with_first_ask();
    let (_, lines) = f.run(&ask_args(&agent, &task, &lead, &[])).expect("ask");
    let out = parsed(&lines[0]);
    let request_id = out["requestId"].as_str().expect("requestId");
    assert!(request_id.starts_with("req"), "{request_id}");
    assert_eq!(f.rows("messages").len(), 2);
}

#[test]
fn ask_retry_same_request_id_idempotent() {
    let f = Fixture::new();
    let (agent, task, lead) = f.spawn_with_first_ask();
    let args = ask_args(&agent, &task, &lead, &["--request-id", "req-retry"]);
    let (_, first) = f.run(&args).expect("first");
    let messages = f.rows("messages");
    let runs = f.rows("runs");
    let (code, second) = f.run(&args).expect("retry");
    assert_eq!(code, 0);
    assert_eq!(parsed(&first[0])["runId"], parsed(&second[0])["runId"]);
    assert_eq!(first, second, "the same line");
    assert_eq!(f.rows("messages"), messages, "still one new message");
    assert_eq!(messages.len(), 2);
    assert_eq!(f.rows("runs"), runs, "no second run");
    assert_eq!(f.rows("tasks").len(), 1);
}

#[test]
fn ask_refuses_unknown_flag_and_missing_task() {
    let f = Fixture::new();
    let (agent, task, lead) = f.spawn_with_first_ask();
    let messages = f.rows("messages");
    let runs = f.rows("runs");
    let base = ask_args(&agent, &task, &lead, &[]);
    let without_task: Vec<&str> = base
        .iter()
        .copied()
        .enumerate()
        .filter(|(i, _)| !(6..8).contains(i))
        .map(|(_, a)| a)
        .collect();
    let mut cases: Vec<(&str, Vec<&str>)> = vec![
        ("missing task", without_task),
        (
            "unknown flag",
            ask_args(&agent, &task, &lead, &["--bogus", "x"]),
        ),
        (
            "repeat",
            ask_args(&agent, &task, &lead, &["--agent", "other"]),
        ),
        (
            "missing value",
            ask_args(&agent, &task, &lead, &["--request-id"]),
        ),
        (
            "other data dir",
            ask_args(&agent, &task, &lead, &["--data-dir", "/somewhere/else"]),
        ),
        ("stray argument", ask_args(&agent, &task, &lead, &["loose"])),
    ];
    cases.push((
        "no agent",
        base.iter()
            .copied()
            .enumerate()
            .filter(|(i, _)| !(4..6).contains(i))
            .map(|(_, a)| a)
            .collect(),
    ));
    for (label, args) in cases {
        let error = f.run(&args).expect_err(label);
        assert_eq!(error.code, ErrorCode::InvalidInput, "{label}: {error:?}");
    }
    assert_eq!(f.rows("messages"), messages, "nothing written");
    assert_eq!(f.rows("runs"), runs, "nothing written");
    assert_eq!(f.rows("tasks").len(), 1, "no task created");
    let error = f
        .run(&ask_args(&agent, "task_missing", &lead, &[]))
        .expect_err("a task that does not exist");
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(f.rows("runs"), runs, "no reserved run");
    assert_eq!(f.rows("messages"), messages, "no message");
    assert_eq!(f.rows("tasks").len(), 1, "no task created");
}

#[test]
fn ask_rejects_pilot_guessed_flag_spellings() {
    let f = Fixture::new();
    let (agent, task, lead) = f.spawn_with_first_ask();
    for guessed in ["--text", "--message"] {
        let mut args = ask_args(&agent, &task, &lead, &[]);
        args.extend_from_slice(&[guessed, "write the second report"]);
        let error = f.run(&args).expect_err(guessed);
        assert_eq!(error.code, ErrorCode::InvalidInput, "{guessed}: {error:?}");
        assert_eq!(
            error.message,
            format!("unknown flag: {guessed} / 未知旗標：{guessed}"),
            "{guessed} keeps the unknown-flag error"
        );
    }
}

#[test]
fn ask_agent_actor_refused() {
    let f = Fixture::new();
    let (agent, task, lead) = f.spawn_with_first_ask();
    let messages = f.rows("messages");
    let runs = f.rows("runs");
    let actor = format!("agent:{agent}");
    let args = [
        "--project",
        PROJECT,
        "--actor",
        actor.as_str(),
        "--agent",
        agent.as_str(),
        "--task",
        task.as_str(),
        "--task-text",
        "x",
        "--from",
        lead.as_str(),
    ];
    let error = f.run(&args).expect_err("agent actor");
    let direct = f
        .handles
        .begin_ask(&AskRequest {
            routing: None,
            agent: agent.clone(),
            text: "x".into(),
            actor: actor.clone(),
            project_id: Some(PROJECT.into()),
            from: Some(lead.clone()),
            request_id: Some("req-direct".into()),
            task: Some(task.clone()),
            task_assign: true,
            task_tier: None,
            write: true,
            model: None,
            effort: None,
            named_choice: Default::default(),
            timeout_min: None,
            context: None,
            ignore_quota: false,
            kind: None,
            files: Vec::new(),
        })
        .expect_err("owner refusal");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(error.code, direct.code);
    assert_eq!(f.rows("messages"), messages, "nothing written");
    assert_eq!(f.rows("runs"), runs, "nothing written");
}

#[test]
fn ask_flag_overrides_reach_stored_run() {
    let f = Fixture::new();
    let (agent, task, lead) = f.spawn_with_first_ask();

    let choice = choice_inputs(BTreeMap::new());
    let (code, lines) = f
        .run_choice(
            &ask_args(
                &agent,
                &task,
                &lead,
                &[
                    "--request-id",
                    "req-flag",
                    "--model",
                    "model-flag",
                    "--effort",
                    "turbo",
                ],
            ),
            &choice,
        )
        .expect("ask with flags");
    assert_eq!(code, 0);
    assert_eq!(lines.len(), 1, "one JSON line");
    let out = parsed(&lines[0]);
    assert_eq!(out["model"], "model-flag");
    assert_eq!(out["effort"], "turbo");
    assert_eq!(out["source"]["model"], "flag");
    assert_eq!(out["source"]["effort"], "flag");
    let run_id = out["runId"].as_str().expect("runId");
    let stored = stored_run(&f, run_id);
    assert_eq!(text(&stored, "status").as_deref(), Some("queued"));
    assert_eq!(text(&stored, "model").as_deref(), Some("model-flag"));
    assert_eq!(text(&stored, "effort").as_deref(), Some("turbo"));
}

#[test]
fn ask_policy_choice_reaches_stored_run() {
    let f = Fixture::new();
    let (agent, task, lead) = f.spawn_with_first_ask();
    let choice = choice_inputs(worker_assignment("model-one", "high"));
    let (code, lines) = f
        .run_choice(
            &ask_args(&agent, &task, &lead, &["--request-id", "req-policy"]),
            &choice,
        )
        .expect("ask without flags");
    assert_eq!(code, 0);
    assert_eq!(lines.len(), 1, "one JSON line");
    let out = parsed(&lines[0]);
    assert_eq!(out["model"], "model-one");
    assert_eq!(out["effort"], "high");
    assert_eq!(out["source"]["model"], "policy");
    assert_eq!(out["source"]["effort"], "policy");
    let run_id = out["runId"].as_str().expect("runId");
    let stored = stored_run(&f, run_id);
    assert_eq!(text(&stored, "status").as_deref(), Some("queued"));
    assert_eq!(text(&stored, "model").as_deref(), Some("model-one"));
    assert_eq!(text(&stored, "effort").as_deref(), Some("high"));
}

include!("n01_ask_model_tests.rs");

#[path = "n01_agent_choice_tests.rs"]
mod choice_tests;

/// LIVEFIND3 point 2 (QUOTALIVE F14): the seat start gate says the pool
/// is used up; the ask still queues, but says so at once. Seats in
/// `free` can start; every other seat is held.
struct HeldSessions {
    free: Vec<String>,
}

impl wefton_feature_ports::sessions::SessionService for HeldSessions {
    fn check_seat_start(
        &self,
        _project_id: &str,
        agent_id: &str,
    ) -> Result<wefton_feature_ports::sessions::SeatStartStatus, WeftonError> {
        if self.free.iter().any(|free| free == agent_id) {
            return Ok(wefton_feature_ports::sessions::SeatStartStatus::CanStart);
        }
        Ok(wefton_feature_ports::sessions::SeatStartStatus::Cannot {
            code: "runtime_quota_held".into(),
            reason: "quota used up until 2026-12-28T00:00:00Z".into(),
            ends_at: Some("2026-12-28T00:00:00Z".into()),
        })
    }

    fn session_command(
        &self,
        _command: &wefton_feature_ports::sessions::SessionCommand,
    ) -> Result<(), WeftonError> {
        panic!("unexpected SessionService call")
    }

    fn start_turn(
        &self,
        _request: &wefton_contracts::turn_contract::TurnRequest,
        _on_event: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
    ) -> Result<wefton_contracts::turn_contract::TurnResult, WeftonError> {
        panic!("unexpected SessionService call")
    }

    fn cancel_turn(
        &self,
        _request: &wefton_contracts::turn_contract::CancellationRequest,
    ) -> Result<wefton_contracts::turn_contract::CloseResult, WeftonError> {
        panic!("unexpected SessionService call")
    }

    fn close_session(
        &self,
        _request: &wefton_contracts::turn_contract::CloseRequest,
    ) -> Result<wefton_contracts::turn_contract::CloseResult, WeftonError> {
        panic!("unexpected SessionService call")
    }

    fn assemble_prompt(
        &self,
        _session_id: &str,
    ) -> Result<wefton_feature_ports::sessions::PromptAssembly, WeftonError> {
        panic!("unexpected SessionService call")
    }

    fn claim_work(
        &self,
        _identity: &wefton_contracts::platform_tree_records::WorkIdentity,
    ) -> Result<wefton_contracts::platform_tree_records::WorkClaimResult, WeftonError> {
        panic!("unexpected SessionService call")
    }

    fn latest_event(
        &self,
        _project_id: &str,
    ) -> Result<wefton_contracts::usage_outcome_records::UsageLifecycleEvent, WeftonError> {
        panic!("unexpected SessionService call")
    }

    fn run_durations(
        &self,
        _project_id: &str,
        _run_ids: &[String],
    ) -> Result<Vec<wefton_feature_ports::sessions::RunDuration>, WeftonError> {
        panic!("unexpected SessionService call")
    }

    fn ask_agent(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<wefton_feature_ports::sessions::AskHandle, WeftonError> {
        panic!("unexpected SessionService call")
    }

    fn begin_ask(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<wefton_feature_ports::sessions::AskHandle, WeftonError> {
        panic!("unexpected SessionService call")
    }

    fn run_status(
        &self,
        _run_id: &str,
    ) -> Result<wefton_feature_ports::sessions::RunRecord, WeftonError> {
        panic!("unexpected SessionService call")
    }

    fn wait_run(
        &self,
        _run_id: &str,
        _timeout: std::time::Duration,
    ) -> Result<wefton_feature_ports::sessions::RunRecord, WeftonError> {
        panic!("unexpected SessionService call")
    }

    fn agent_runs(
        &self,
        _agent: Option<&str>,
        _project_id: Option<&str>,
        _finalize: Option<&str>,
        _actor: Option<&str>,
        _force: bool,
        _reason: Option<&str>,
    ) -> Result<Vec<wefton_feature_ports::sessions::RunListRow>, WeftonError> {
        panic!("unexpected SessionService call")
    }

    fn request_status(
        &self,
        _project_id: &str,
        _request_message_id: &str,
    ) -> Result<V, WeftonError> {
        panic!("unexpected SessionService call")
    }

    fn stop_session(
        &self,
        _agent: &str,
        _actor: &str,
        _project: Option<&str>,
        _grace: Option<std::time::Duration>,
        _force_unconfirmed: bool,
    ) -> Result<V, WeftonError> {
        panic!("unexpected SessionService call")
    }

    fn runner_status(&self, _project_id: &str, _actor: &str) -> Result<V, WeftonError> {
        panic!("unexpected SessionService call")
    }
}

fn held_ask(
    f: &Fixture,
    agent: &str,
    task: &str,
    lead: &str,
    sessions: &dyn wefton_feature_ports::sessions::SessionService,
    choice: &ChoiceInputs,
) -> (i32, Vec<String>) {
    let argv: Vec<String> = ask_args(
        agent,
        task,
        lead,
        &[
            "--request-id",
            "req-held",
            "--task-text",
            "write the report",
        ],
    )
    .iter()
    .map(|a| (*a).to_string())
    .collect();
    let mut lines = Vec::new();
    let code = dispatch_with_choice(
        &argv,
        &f.context,
        f.handles.as_ref(),
        Some(sessions),
        AskChoices::Provided(choice),
        &mut |line| lines.push(line),
    )
    .expect("ask queues");
    (code, lines)
}

/// The question is kept and answered when the hold ends; a REAL seat
/// that can take it now is named with the whole command, which runs as
/// it stands. The task's hand-over is separate, real-seated too, and no
/// printed command carries a placeholder.
#[test]
fn ask_to_a_held_seat_keeps_the_question_and_names_a_real_seat() {
    let f = Fixture::new();
    let (agent, task, lead) = f.spawn_with_first_ask();
    let free = f.spawn("standby");
    let choice = choice_inputs(worker_assignment("model-one", "high"));
    let sessions = HeldSessions {
        free: vec![free.clone()],
    };
    let (code, lines) = held_ask(&f, &agent, &task, &lead, &sessions, &choice);
    assert_eq!(code, 0);
    let hold = lines
        .iter()
        .find(|line| line.contains("is held"))
        .expect("a hold line");
    assert!(hold.contains("stays queued"), "{hold}");
    assert!(hold.contains("2026-12-28T00:00:00Z"), "{hold}");
    assert!(hold.contains("req-held"), "{hold}");
    assert!(hold.contains(&task), "{hold}");
    assert!(hold.contains("會保留"), "{hold}");
    assert!(
        hold.contains(&format!("wefton agent ask --agent {free}")),
        "a real seat with the whole command: {hold}"
    );
    assert!(hold.contains("--task-text"), "{hold}");
    assert!(!hold.contains('<') && !hold.contains('>'), "{hold}");
    // The seat holds this task, so its hand-over shows with the same seat.
    let give = lines
        .iter()
        .find(|line| line.contains("to give the task"))
        .expect("a hand-over line");
    assert!(
        give.contains(&format!("wefton task hand-over {task} --agent {free}")),
        "{give}"
    );
    assert!(!give.contains('<') && !give.contains('>'), "{give}");
    let json = lines
        .iter()
        .find(|line| line.starts_with('{'))
        .map(|line| parsed(line))
        .expect("the JSON answer");
    assert_eq!(json["seatHold"]["until"], "2026-12-28T00:00:00Z");
    assert!(
        json["seatHold"]["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("runtime_quota_held")),
        "{json}"
    );
    // The JSON answer stays last: the dispatch ledger rewrites it.
    assert!(lines.last().is_some_and(|line| line.starts_with('{')));

    // The printed command runs as it stands: the same question lands on
    // the named seat.
    let printed = hold.split('`').nth(1).expect("the backticked command");
    let words = shlex::split(printed).expect("quoted words");
    assert_eq!(&words[..3], ["wefton", "agent", "ask"]);
    let mut rerun = Vec::new();
    let code = dispatch_with_choice(
        &words[3..],
        &f.context,
        f.handles.as_ref(),
        None,
        AskChoices::Provided(&choice),
        &mut |line| rerun.push(line),
    )
    .expect("the printed command runs");
    assert_eq!(code, 0);
    let again = rerun
        .iter()
        .find(|line| line.starts_with('{'))
        .map(|line| parsed(line))
        .expect("the re-ask answer");
    assert_eq!(again["agentId"], free.as_str());
    assert_eq!(again["taskId"], task.as_str());
}

/// No seat can take it now: say that instead, with no hand-over command
/// that names nobody.
#[test]
fn ask_to_a_held_seat_with_no_free_seat_says_so() {
    let f = Fixture::new();
    let (agent, task, lead) = f.spawn_with_first_ask();
    let choice = choice_inputs(worker_assignment("model-one", "high"));
    let sessions = HeldSessions { free: vec![] };
    let (code, lines) = held_ask(&f, &agent, &task, &lead, &sessions, &choice);
    assert_eq!(code, 0);
    let hold = lines
        .iter()
        .find(|line| line.contains("is held"))
        .expect("a hold line");
    assert!(hold.contains("stays queued"), "{hold}");
    assert!(hold.contains("no other seat can take it now"), "{hold}");
    assert!(!hold.contains("agent ask"), "{hold}");
    assert!(!hold.contains('<') && !hold.contains('>'), "{hold}");
    assert!(
        lines.iter().all(|line| !line.contains("hand-over")),
        "no hand-over without a real seat: {lines:?}"
    );
    assert!(lines.last().is_some_and(|line| line.starts_with('{')));
}

#![cfg(any(target_os = "linux", windows))]
#[allow(dead_code, unused_imports)]
#[path = "../../../lifecycle/tests/it/u_c4_n01_og_lifecycle_support/mod.rs"]
mod ports;

use crate::harness::agent_rig::*;
use std::{path::Path, sync::Arc, time::Duration};
use wefton_agents::agent_registry;
use wefton_contracts::proto_vocab::{DeliveryState, PluginState};
use wefton_feature_ports::{
    agents::{AgentService, SpawnRequest},
    compose::{self, BoundService, ServiceSlot},
    messages::MessageService,
    plugins::{ManifestEntry, PluginService, ProbeReport},
    sessions::AskRequest,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue as V, WeftonError};
use wefton_state_ports::store::{InsertRecord, StatePorts, StoredRecord};

const P1: &str = "project_0123456789abcdef0123456789abcdef";
const P2: &str = "project_fedcba9876543210fedcba9876543210";
const SCOPE: &str = "collection requires a different store scope";

struct Ready;
impl PluginService for Ready {
    fn manifest_inventory(&self) -> Res<Vec<ManifestEntry>> {
        Ok(vec![ManifestEntry {
            id: "vendor.cli".into(),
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

struct Fixture {
    _temp: tempfile::TempDir,
    _graph: compose::ServiceGraph,
    root: std::path::PathBuf,
    state: Arc<wefton_storage::st_store::StorageStatePorts>,
    handles: Arc<compose::ServiceHandles>,
}

impl Fixture {
    fn new() -> Self {
        use wefton_storage::{
            st_audit_log::{AuditLogOptions, open_audit_log},
            st_store::{FileStoreOptions, open_file_store, storage_state_ports},
        };
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let repos = [make_repo(&root, "repo-1"), make_repo(&root, "repo-2")];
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
        for (id, repo) in [P1, P2].into_iter().zip(&repos) {
            state
                .store()
                .insert(
                    "projects",
                    &InsertRecord {
                        id: id.into(),
                        fields: [
                            ("name".into(), V::String(id.into())),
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
        }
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
        Self {
            _temp: temp,
            _graph: graph,
            root,
            state,
            handles,
        }
    }

    fn spawn(&self, project: &str, name: &str) -> String {
        let V::Object(made) = self
            .handles
            .spawn_agent(&SpawnRequest {
                project_id: project.into(),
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
        match made.get("id") {
            Some(V::String(id)) => id.clone(),
            other => panic!("spawn id: {other:?}"),
        }
    }

    fn ask(&self, project: &str, to: &str, from: &str, request_id: &str) -> AskRequest {
        AskRequest {
            routing: None,
            agent: to.into(),
            text: format!("write the report {request_id}"),
            actor: "human:alice".into(),
            project_id: Some(project.into()),
            from: Some(from.into()),
            request_id: Some(request_id.into()),
            task: None,
            task_assign: true,
            task_tier: None,
            write: false,
            model: None,
            effort: None,
            named_choice: Default::default(),
            timeout_min: None,
            context: None,
            ignore_quota: false,
            kind: None,
            files: Vec::new(),
        }
    }

    fn begin(&self, project: &str, tag: &str) -> (String, String, String) {
        let lead = self.spawn(project, &format!("lead-{tag}"));
        let worker = self.spawn(project, &format!("worker-{tag}"));
        let result = self
            .handles
            .begin_ask(&self.ask(project, &worker, &lead, &format!("req-{tag}")))
            .expect("real begin_ask");
        (
            worker,
            result_text(&result, "requestMessageId"),
            result_text(&result, "taskId"),
        )
    }

    fn rows(&self, project: &str, collection: &str) -> Vec<StoredRecord> {
        self.state
            .project_store(project)
            .unwrap()
            .list(collection, &|_| true)
            .unwrap()
    }
}

fn make_repo(root: &Path, name: &str) -> std::path::PathBuf {
    let repo = root.join(name);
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
    repo
}

fn result_text(result: &V, key: &str) -> String {
    match result {
        V::Object(fields) => match fields.get(key) {
            Some(V::String(value)) => value.clone(),
            other => panic!("{key}: {other:?}"),
        },
        other => panic!("result: {other:?}"),
    }
}

fn field<'a>(value: &'a V, key: &str) -> &'a V {
    match value {
        V::Object(fields) => fields
            .get(key)
            .unwrap_or_else(|| panic!("no {key} in {value:?}")),
        other => panic!("not an object: {other:?}"),
    }
}

fn reason(error: &WeftonError) -> Option<&str> {
    match error.details.get("reason") {
        Some(V::String(reason)) => Some(reason),
        _ => None,
    }
}

fn queue_ids(page: &V) -> Vec<String> {
    let V::Array(items) = field(page, "items") else {
        panic!("items: {page:?}")
    };
    items.iter().map(|item| result_text(item, "id")).collect()
}

fn inbox_ids(page: &V) -> Vec<String> {
    let V::Array(rows) = field(page, "messages") else {
        panic!("messages: {page:?}")
    };
    rows.iter().map(|row| result_text(row, "id")).collect()
}

#[test]
fn msgscope_begin_ask_message_lives_in_the_project_store_only() {
    let f = Fixture::new();
    let (_worker, message_id, _task) = f.begin(P1, "a");

    let stored = f
        .state
        .project_store(P1)
        .unwrap()
        .get("messages", &message_id)
        .unwrap()
        .expect("the message is in the P1 store");
    assert_eq!(stored.fields.get("project_id"), Some(&V::String(P1.into())));
    let V::Object(body) = stored.fields.get("body").expect("body") else {
        panic!("body is not an object")
    };
    assert!(matches!(body.get("text"), Some(V::String(_))), "{body:?}");

    let error = f.state.store().get("messages", &message_id).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, SCOPE);
    let error = f.state.store().list("messages", &|_| true).unwrap_err();
    assert_eq!(error.message, SCOPE);
    let error = f
        .state
        .store()
        .list("turn-contexts", &|_| true)
        .unwrap_err();
    assert_eq!(error.message, SCOPE);

    assert!(
        f.state
            .project_store(P2)
            .unwrap()
            .get("messages", &message_id)
            .unwrap()
            .is_none()
    );
}

#[test]
fn msgscope_facade_queue_then_advance_delivery_on_the_real_store() {
    let f = Fixture::new();
    let (worker, message_id, _task) = f.begin(P1, "a");

    let queue = f.handles.queue(&worker, "human:alice", 0, 200).unwrap();
    assert_eq!(queue_ids(&queue), vec![message_id.clone()]);
    let inbox = f.handles.inbox(&worker, 0, 200).unwrap();
    assert_eq!(inbox_ids(&inbox), vec![message_id.clone()]);

    let routed = f
        .handles
        .advance_delivery(&message_id, "human:alice", DeliveryState::Routed, None)
        .unwrap();
    assert_eq!(result_text(&routed, "delivery_state"), "ROUTED");
    let stored = f
        .state
        .project_store(P1)
        .unwrap()
        .get("messages", &message_id)
        .unwrap()
        .unwrap();
    assert_eq!(
        stored.fields.get("delivery_state"),
        Some(&V::String("ROUTED".into()))
    );

    let lock = format!("locks/project-{P1}.lock");
    let project_lock = f.root.join("projects").join(P1).join(&lock);
    let global_lock = f.root.join(&lock);
    assert!(project_lock.exists(), "no lock file in the project dir");
    for path in [&project_lock, &global_lock] {
        if path.exists() {
            std::fs::rename(path, path.with_extension("moved")).unwrap();
        }
    }
    f.handles
        .advance_delivery(&message_id, "human:alice", DeliveryState::Injected, None)
        .unwrap();
    assert!(project_lock.exists(), "no lock file in the project dir");
    assert!(
        !global_lock.exists(),
        "a lock file was made in the global dir"
    );
}

#[test]
fn msgscope_two_projects_isolation() {
    let f = Fixture::new();
    let (worker1, message1, _) = f.begin(P1, "a");
    let (worker2, message2, _) = f.begin(P2, "b");
    assert_ne!(message1, message2);

    let queue2 = f.handles.queue(&worker2, "human:alice", 0, 200).unwrap();
    assert_eq!(queue_ids(&queue2), vec![message2.clone()]);
    let queue1 = f.handles.queue(&worker1, "human:alice", 0, 200).unwrap();
    assert_eq!(queue_ids(&queue1), vec![message1.clone()]);
    let inbox2 = f.handles.inbox(&worker2, 0, 200).unwrap();
    assert_eq!(inbox_ids(&inbox2), vec![message2.clone()]);

    let error = f
        .handles
        .advance_delivery(
            &message1,
            &format!("agent:{worker2}"),
            DeliveryState::Routed,
            None,
        )
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    let stored = f
        .state
        .project_store(P1)
        .unwrap()
        .get("messages", &message1)
        .unwrap()
        .unwrap();
    assert_eq!(
        stored.fields.get("delivery_state"),
        Some(&V::String("QUEUED".into()))
    );

    let error = f
        .handles
        .advance_delivery("msg-unknown", "human:alice", DeliveryState::Routed, None)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(reason(&error), Some("message_not_found"));
    let error = f
        .handles
        .queue("agent-unknown", "human:alice", 0, 10)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(reason(&error), Some("agent_not_found"));

    let copy = f
        .state
        .project_store(P1)
        .unwrap()
        .get("messages", &message1)
        .unwrap()
        .unwrap();
    f.state
        .project_store(P2)
        .unwrap()
        .insert(
            "messages",
            &InsertRecord {
                id: message1.clone(),
                fields: copy.fields,
            },
        )
        .unwrap();
    let error = f
        .handles
        .advance_delivery(&message1, "human:alice", DeliveryState::Routed, None)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::IntegrityFailure);
}

#[test]
fn msgscope_task_calls_on_the_real_store() {
    let f = Fixture::new();
    let (_worker, _message, task_id) = f.begin(P1, "a");
    assert_eq!(f.rows(P1, "tasks").len(), 1, "the ask task is in P1");

    let task = f.handles.get_task(&task_id).unwrap();
    assert_eq!(result_text(&task, "id"), task_id);
    assert_eq!(result_text(&task, "projectId"), P1);
    let listed = f.handles.list_tasks(P1).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(result_text(&listed[0], "id"), task_id);
    assert_eq!(f.handles.tasks(P1).unwrap().len(), 1);
    assert!(f.handles.tasks(P2).unwrap().is_empty());

    let cancelled = f.handles.cancel_task(&task_id, "human:alice").unwrap();
    assert_eq!(result_text(&cancelled, "state"), "CANCELLED");
    let stored = f.rows(P1, "tasks");
    assert_eq!(
        stored[0].fields.get("state"),
        Some(&V::String("CANCELLED".into()))
    );

    let error = f.handles.get_task("task-unknown").unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(reason(&error), Some("task_not_found"));
    let error = f
        .handles
        .cancel_task("task-unknown", "human:alice")
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    let error = f.handles.tasks("project_nope").unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
}

#[test]
fn msgscope_unknown_task_is_task_not_found_for_every_call_and_actor() {
    let f = Fixture::new();
    let _ = f.begin(P1, "a");
    for id in ["task-unknown", ""] {
        for actor in ["human:alice", "agent:worker"] {
            let errors = [
                f.handles
                    .report_task(id, actor, &[], &[], Some("done"))
                    .unwrap_err(),
                f.handles.cancel_task(id, actor).unwrap_err(),
                f.handles.delegate_task(id, actor, "agent-x").unwrap_err(),
                f.handles.get_task(id).unwrap_err(),
            ];
            for error in errors {
                assert_eq!(error.code, ErrorCode::NotFound, "{id:?} {actor}: {error:?}");
                assert_eq!(reason(&error), Some("task_not_found"), "{id:?} {actor}");
            }
        }
    }
    for id in ["message-unknown", ""] {
        let error = f
            .handles
            .advance_delivery(id, "agent:worker", DeliveryState::Routed, None)
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::NotFound, "{id:?}");
        assert_eq!(reason(&error), Some("message_not_found"), "{id:?}");
    }
}

fn assert_usage_unknown(task: &V) {
    let usage = field(task, "token_usage");
    assert_eq!(result_text(usage, "coverage"), "unavailable");
    let V::Array(reasons) = field(usage, "reasons") else {
        panic!("reasons: {usage:?}")
    };
    assert_eq!(reasons, &vec![V::String("token_source_not_wired".into())]);
    let totals = field(usage, "totals");
    for key in [
        "turns",
        "unknown_turns",
        "input_tokens",
        "output_tokens",
        "cached_input_tokens",
        "cached_output_tokens",
        "total_tokens",
    ] {
        assert_eq!(field(totals, key), &V::Null, "{key} must be null, not 0");
    }
    for key in ["by_agent", "by_model", "turns"] {
        assert_eq!(field(usage, key), &V::Array(vec![]), "{key}");
    }
}

#[test]
fn tokens_unwired_task_get_ok_unknown() {
    let f = Fixture::new();
    let (_worker, _message, task_id) = f.begin(P1, "a");
    let task = f
        .handles
        .get_task(&task_id)
        .expect("get_task on the real wiring");
    assert_eq!(result_text(&task, "id"), task_id);
    assert_usage_unknown(&task);
}

#[test]
fn tokens_unwired_task_list_ok() {
    let f = Fixture::new();
    let (_worker, _message, task_id) = f.begin(P1, "a");
    let listed = f
        .handles
        .list_tasks(P1)
        .expect("list_tasks on the real wiring");
    assert_eq!(listed.len(), 1);
    assert_eq!(result_text(&listed[0], "id"), task_id);
    assert_usage_unknown(&listed[0]);
}

#[test]
fn msgscope_dispatch_reads_budget_from_root_project_store() {
    use wefton_feature_ports::messages::DispatchAction;
    let f = Fixture::new();
    let dispatcher = f.spawn(P1, "dispatcher-scope");
    let (worker, _message, task) = f.begin(P1, "dispatch-scope");
    let project_store = f.state.project_store(P1).unwrap();
    project_store
        .update("agents", &dispatcher, None, &mut |row| {
            row.fields
                .insert("role".into(), V::String("dispatcher".into()));
            Ok(None)
        })
        .unwrap();
    project_store
        .update("tasks", &task, None, &mut |row| {
            row.fields
                .insert("assignee".into(), V::String(dispatcher.clone()));
            Ok(None)
        })
        .unwrap();
    f.handles
        .dispatch_action(
            &task,
            &format!("agent:{dispatcher}"),
            &DispatchAction::Assign {
                seat: worker,
                tier: "T2".into(),
                review: "full".into(),
                reviewer: "any".into(),
                skills: Vec::new(),
            },
        )
        .expect("dispatcher must read policy from the root store");
}

#[test]
fn msgscope_dispatch_enforces_root_policy_budget() {
    use wefton_feature_ports::messages::DispatchAction;
    let f = Fixture::new();
    let dispatcher = f.spawn(P1, "dispatcher-budget");
    let (worker, _message, task) = f.begin(P1, "dispatch-budget");
    let project_store = f.state.project_store(P1).unwrap();
    project_store
        .update("agents", &dispatcher, None, &mut |row| {
            row.fields
                .insert("role".into(), V::String("dispatcher".into()));
            Ok(None)
        })
        .unwrap();
    project_store
        .update("tasks", &task, None, &mut |row| {
            row.fields
                .insert("assignee".into(), V::String(dispatcher.clone()));
            row.fields.insert(
                "budgetModelCallsSpent".into(),
                V::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1)),
            );
            Ok(None)
        })
        .unwrap();
    f.state
        .store()
        .update("projects", P1, None, &mut |row| {
            row.fields.insert(
                "policy".into(),
                V::Object(
                    [(
                        "limits".into(),
                        V::Object(
                            [(
                                "task_budget".into(),
                                V::Object(
                                    [(
                                        "max_model_calls".into(),
                                        V::Number(
                                            wefton_foundation::core_error::JsonNumber::Unsigned(1),
                                        ),
                                    )]
                                    .into(),
                                ),
                            )]
                            .into(),
                        ),
                    )]
                    .into(),
                ),
            );
            Ok(None)
        })
        .unwrap();
    let error = f
        .handles
        .dispatch_action(
            &task,
            &format!("agent:{dispatcher}"),
            &DispatchAction::Assign {
                seat: worker,
                tier: "T2".into(),
                review: "full".into(),
                reviewer: "any".into(),
                skills: Vec::new(),
            },
        )
        .expect_err("exhausted root policy must hold dispatch");
    assert_eq!(reason(&error), Some("dispatch_budget_exhausted"));
    // The router's refusal names the cap and the setting too.
    for expected in [
        "task_budget",
        "max_model_calls",
        "wefton settings set task_budget",
    ] {
        assert!(
            error.message.contains(expected),
            "missing {expected:?} in {}",
            error.message
        );
    }
}

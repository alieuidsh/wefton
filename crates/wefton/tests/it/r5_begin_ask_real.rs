#![cfg(any(target_os = "linux", windows))]
#[allow(dead_code, unused_imports)]
#[path = "../../../lifecycle/tests/it/u_c4_n01_og_lifecycle_support/mod.rs"]
mod ports;

#[path = "r5_begin_ask_real/gag_gates.rs"]
mod gag_gates;

pub(crate) mod spawn_lock;

use crate::harness::agent_rig::*;
use std::{
    sync::Arc,
    time::{Duration, SystemTime},
};
use wefton_agents::{agent_dispatch::RequestSend, agent_registry};
use wefton_contracts::proto_vocab::PluginState;
use wefton_feature_ports::{
    agents::{AgentService, SpawnRequest},
    compose::{self, BoundService, ServiceSlot},
    plugins::{ManifestEntry, PluginService, ProbeReport},
    sessions::AskRequest,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue as V, WeftonError};
use wefton_state_ports::store::{InsertRecord, StatePorts, StoredRecord};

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
    state: Arc<wefton_storage::st_store::StorageStatePorts>,
    handles: Arc<compose::ServiceHandles>,
}

impl Fixture {
    fn new() -> Self {
        Self::with_state(|state| state)
    }

    fn with_state(
        wrap: impl FnOnce(Arc<wefton_storage::st_store::StorageStatePorts>) -> Arc<dyn StatePorts>,
    ) -> Self {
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
            state: wrap(state.clone()),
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
            state,
            handles,
        }
    }

    fn spawn(&self, name: &str) -> String {
        self.spawn_purposed(name, None)
    }

    fn spawn_purposed(&self, name: &str, purpose: Option<&str>) -> String {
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
                purpose: purpose.map(str::to_string),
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

    fn ask(&self, to: &str, from: &str, actor: &str, request_id: &str) -> AskRequest {
        AskRequest {
            routing: None,
            agent: to.into(),
            text: "write the report".into(),
            actor: actor.into(),
            project_id: Some(PROJECT.into()),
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

    fn rows(&self, collection: &str) -> Vec<StoredRecord> {
        self.state
            .project_store(PROJECT)
            .unwrap()
            .list(collection, &|_| true)
            .unwrap()
    }
}

fn text(record: &StoredRecord, key: &str) -> Option<String> {
    match record.fields.get(key) {
        Some(V::String(value)) => Some(value.clone()),
        _ => None,
    }
}

fn result_text(result: &V, key: &str) -> String {
    match result {
        V::Object(fields) => match fields.get(key) {
            Some(V::String(value)) => value.clone(),
            other => panic!("{key}: {other:?}"),
        },
        other => panic!("ask result: {other:?}"),
    }
}

#[test]
fn r5_real_named_ask_refuses_changed_assignment_on_replay() {
    let f = Fixture::new();
    let lead = f.spawn("lead");
    let worker = f.spawn("worker");
    let created = f
        .handles
        .begin_ask(&f.ask(&worker, &lead, "human:alice", "create"))
        .expect("create task");
    let mut request = f.ask(&worker, &lead, "human:alice", "named");
    request.task = Some(result_text(&created, "taskId"));
    let first = f.handles.begin_ask(&request).expect("named ask");
    let tasks = f.rows("tasks");
    let messages = f.rows("messages");
    let runs = f.rows("runs");
    request.task_assign = false;
    let error = f
        .handles
        .begin_ask(&request)
        .expect_err("changed assignment refused");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(
        error.details.get("reason"),
        Some(&V::String("request_id_reused".into()))
    );
    assert_eq!(f.rows("tasks"), tasks);
    assert_eq!(f.rows("messages"), messages);
    assert_eq!(f.rows("runs"), runs);
    request.task_assign = true;
    assert_eq!(
        f.handles.begin_ask(&request).expect("original retry"),
        first
    );
}

#[test]
fn r5_real_sender_registry() {
    let f = Fixture::new();
    let lead = f.spawn("lead");
    let worker = f.spawn("worker");
    let request = f.ask(&worker, &lead, "human:alice", "req-real-1");
    let result = f.handles.begin_ask(&request).expect("real begin_ask");
    let task_id = result_text(&result, "taskId");
    let message_id = result_text(&result, "requestMessageId");
    assert_eq!(result_text(&result, "agentId"), worker);
    assert_eq!(result_text(&result, "requestId"), "req-real-1");

    let messages = f.rows("messages");
    assert_eq!(messages.len(), 1, "one stored message");
    assert_eq!(messages[0].id, message_id);
    assert_eq!(
        text(&messages[0], "idempotency_key").as_deref(),
        Some(format!("ask:{PROJECT}:req-real-1").as_str())
    );
    assert_eq!(text(&messages[0], "from").as_deref(), Some(lead.as_str()));
    assert_eq!(text(&messages[0], "to").as_deref(), Some(worker.as_str()));
    assert_eq!(text(&messages[0], "type").as_deref(), Some("TASK_ASSIGN"));
    assert_eq!(
        text(&messages[0], "task_id").as_deref(),
        Some(task_id.as_str())
    );

    let tasks = f.rows("tasks");
    assert_eq!(tasks.len(), 1, "one task");
    assert_eq!(tasks[0].id, task_id);
    assert_eq!(
        text(&tasks[0], "assignee").as_deref(),
        Some(worker.as_str())
    );

    let runs = f.rows("runs");
    assert_eq!(runs.len(), 1, "one run row");
    assert_eq!(text(&runs[0], "status").as_deref(), Some("queued"));
    assert_eq!(text(&runs[0], "actor").as_deref(), Some("human:alice"));
    assert_eq!(
        text(&runs[0], "requestMessageId").as_deref(),
        Some(message_id.as_str())
    );

    assert_eq!(runs[0].version, 4, "four committed writes");
    let audited: Vec<_> = f
        .state
        .audit()
        .read_since(0, &mut |_| {})
        .expect("read audit")
        .into_iter()
        .filter(|record| record.action.starts_with("run."))
        .collect();
    let actions: Vec<_> = audited.iter().map(|r| r.action.as_str()).collect();
    assert_eq!(
        actions,
        ["run.reserve", "run.task", "run.plan", "run.queue"],
        "one audit event per row write, in order"
    );
    for record in &audited {
        assert_eq!(record.actor, "human:alice");
        assert_eq!(record.scope, V::String(format!("run:{}", runs[0].id)));
    }
    for collection in ["runs", "tasks", "messages"] {
        match f.state.store().list(collection, &|_| true) {
            Ok(found) => assert!(
                found.is_empty(),
                "the global store holds a {collection} row"
            ),
            Err(error) => assert_eq!(error.code, ErrorCode::InvalidInput, "{collection}"),
        }
    }

    let again = f.handles.begin_ask(&request).expect("retry");
    assert_eq!(again, result);
    assert_eq!(f.rows("messages"), messages, "no second message");
    assert_eq!(f.rows("tasks"), tasks, "no second task");
    assert_eq!(f.rows("runs"), runs, "row untouched");

    let bob = f.ask(&worker, &lead, "human:bob", "req-real-1");
    let error = f.handles.begin_ask(&bob).expect_err("other actor");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(f.rows("messages"), messages);
    assert_eq!(f.rows("runs"), runs);

    let sender = wefton_agents::agent_dispatch::message_request_sender(
        f.state.clone(),
        f.handles.clone(),
        f.handles.clone(),
        Arc::new(wefton_process::clock::NativeClock),
    );
    let same = RequestSend {
        named_choice: Default::default(),
        use_task_brief: false,
        dispatch_decision: false,
        owner_epoch: 0,
        routing: None,
        project_id: PROJECT.into(),
        from: lead.clone(),
        to: worker.clone(),
        task_id: Some(task_id.clone()),
        task_assign: true,
        text: "write the report".into(),
        idempotency_key: format!("ask:{PROJECT}:req-real-1"),
        message_id: message_id.clone(),
        context: None,
        actor: "human:alice".into(),
    };
    assert_eq!(sender.send(&same).expect("same content"), message_id);
    assert_eq!(f.rows("messages"), messages, "still one message");
    let other_id = wefton_foundation::core_ids::new_id("msg").unwrap();
    let other = RequestSend {
        text: "write another report".into(),
        message_id: wefton_foundation::core_ids::opaque_id_text(&other_id).to_string(),
        ..same.clone()
    };
    let error = sender.send(&other).expect_err("same key, other content");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(
        f.rows("messages"),
        messages,
        "nothing stored by the refusal"
    );
    assert!(
        !sender
            .message_exists(PROJECT, &other.message_id)
            .expect("lookup"),
        "the refused message id is not stored"
    );
}

#[test]
fn r5_real_concurrent_callers_store_one_message() {
    let f = Fixture::new();
    let lead = f.spawn("lead");
    let worker = f.spawn("worker");
    let request = f.ask(&worker, &lead, "human:alice", "req-real-race");
    let results: Vec<_> = std::thread::scope(|scope| {
        let callers: Vec<_> = (0..4)
            .map(|_| scope.spawn(|| f.handles.begin_ask(&request)))
            .collect();
        callers.into_iter().map(|c| c.join().unwrap()).collect()
    });
    let first = results[0].as_ref().expect("first caller");
    for result in &results {
        assert_eq!(result.as_ref().expect("every caller succeeds"), first);
    }
    assert_eq!(f.rows("messages").len(), 1, "one message");
    assert_eq!(f.rows("tasks").len(), 1, "one task");
    let runs = f.rows("runs");
    assert_eq!(runs.len(), 1, "one run row");
    assert_eq!(text(&runs[0], "status").as_deref(), Some("queued"));
}

#[test]
fn r5_real_forged_and_agent_actors_refused_nothing_written() {
    let f = Fixture::new();
    let lead = f.spawn("lead");
    let worker = f.spawn("worker");
    for actor in [
        format!("agent:{lead}"),
        format!("agent:{worker}"),
        "human:   ".to_string(),
    ] {
        let request = f.ask(&worker, &lead, &actor, "req-real-refused");
        let error = f.handles.begin_ask(&request).expect_err("refused");
        let want = if actor.starts_with("agent:") {
            ErrorCode::Forbidden
        } else {
            ErrorCode::InvalidInput
        };
        assert_eq!(error.code, want, "{actor}");
        assert!(f.rows("messages").is_empty(), "no message for {actor}");
        assert!(f.rows("runs").is_empty(), "no run row for {actor}");
    }
}

struct EightDaysLater;
impl wefton_execution_ports::clock::ClockPort for EightDaysLater {
    fn now(&self) -> SystemTime {
        wefton_process::clock::NativeClock.now() + Duration::from_secs(8 * 24 * 3600)
    }
    fn sleep(&self, ms: u64) {
        wefton_process::clock::NativeClock.sleep(ms)
    }
    fn reconcile_clock(
        &self,
        clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Res<wefton_contracts::platform_policy_records::ClockReconcileResult> {
        wefton_process::clock::NativeClock.reconcile_clock(clock)
    }
}

#[test]
fn r5_real_sender_planned_id_is_found_past_the_key_window() {
    let f = Fixture::new();
    // Delivery needs real registered agents, but neither runs a checkout.
    let register = |name| {
        let mut request = request_spawn(name, "human:test");
        request.no_create_worktree = true;
        result_text(&f.handles.spawn_agent(&request).unwrap(), "id")
    };
    let lead = register("lead");
    let worker = register("worker");
    let request = f.ask(&worker, &lead, "human:alice", "req-real-late");
    let result = f.handles.begin_ask(&request).expect("real begin_ask");
    let task_id = result_text(&result, "taskId");
    let message_id = result_text(&result, "requestMessageId");
    let messages = f.rows("messages");
    assert_eq!(messages.len(), 1);

    let later = wefton_agents::agent_dispatch::message_request_sender(
        f.state.clone(),
        f.handles.clone(),
        f.handles.clone(),
        Arc::new(EightDaysLater),
    );
    let same = RequestSend {
        named_choice: Default::default(),
        use_task_brief: false,
        dispatch_decision: false,
        owner_epoch: 0,
        routing: None,
        project_id: PROJECT.into(),
        from: lead.clone(),
        to: worker.clone(),
        task_id: Some(task_id.clone()),
        task_assign: true,
        text: "write the report".into(),
        idempotency_key: format!("ask:{PROJECT}:req-real-late"),
        message_id: message_id.clone(),
        context: None,
        actor: "human:alice".into(),
    };
    assert_eq!(later.send(&same).expect("past the window"), message_id);
    assert_eq!(f.rows("messages"), messages, "still one message");

    let other = RequestSend {
        text: "write another report".into(),
        ..same.clone()
    };
    let error = later.send(&other).expect_err("same id, other content");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(
        f.rows("messages"),
        messages,
        "nothing stored by the refusal"
    );

    let fresh = wefton_foundation::core_ids::new_id("msg").unwrap();
    let fresh = RequestSend {
        message_id: wefton_foundation::core_ids::opaque_id_text(&fresh).to_string(),
        ..same.clone()
    };
    let stored = later.send(&fresh).expect("a new id past the window");
    assert_ne!(stored, message_id);
    assert_eq!(f.rows("messages").len(), 2);
}

fn request_spawn(name: &str, actor: &str) -> SpawnRequest {
    SpawnRequest {
        project_id: PROJECT.into(),
        role: "worker".into(),
        actor: actor.into(),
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
    }
}

#[test]
fn r5_spawn_request_is_atomic_and_retries_after_spawn() {
    let f = Fixture::new();
    let request = request_spawn("worker-request", "human:alice");
    let first = f
        .handles
        .spawn_agent_for_request(&request, "request-one")
        .unwrap();
    let id = result_text(&first, "id");
    let retry = f
        .handles
        .spawn_agent_for_request(&request, "request-one")
        .unwrap();
    assert_eq!(result_text(&retry, "id"), id);
    assert_eq!(f.rows("spawn-claims").len(), 1);
    assert_eq!(f.rows("spawn-claim-agents").len(), 1);
    let other_actor = request_spawn("worker-request", "human:bob");
    assert_eq!(
        f.handles
            .spawn_agent_for_request(&other_actor, "request-one")
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    let other_name = request_spawn("other-worker", "human:alice");
    assert_eq!(
        f.handles
            .spawn_agent_for_request(&other_name, "request-one")
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
}

#[test]
fn r5_spawn_request_replay_refuses_changed_model_or_runtime() {
    let f = Fixture::new();
    let mut request = request_spawn("worker-config", "human:alice");
    request.runtime = Some("vendor.cli".into());
    request.model = Some("model/1".into());
    let first = f
        .handles
        .spawn_agent_for_request(&request, "request-config")
        .unwrap();
    let id = result_text(&first, "id");
    f.state
        .project_store(PROJECT)
        .unwrap()
        .update("agents", &id, None, &mut |row| {
            row.fields.insert("modelId".into(), V::Null);
            Ok(Some(row.clone()))
        })
        .unwrap();
    let before = f.rows("agents");
    let identical = f
        .handles
        .spawn_agent_for_request(&request, "request-config")
        .unwrap();
    assert_eq!(result_text(&identical, "id"), id);

    let errors =
        [("vendor.cli", "model-two"), ("vendor.other", "model/1")].map(|(runtime, model)| {
            request.runtime = Some(runtime.into());
            request.model = Some(model.into());
            f.handles
                .spawn_agent_for_request(&request, "request-config")
                .err()
                .map(|error| error.code)
        });
    assert_eq!(
        errors,
        [Some(ErrorCode::Conflict), Some(ErrorCode::Conflict)]
    );
    assert_eq!(f.rows("agents"), before);
    assert_eq!(f.rows("spawn-claims").len(), 1);
}

#[test]
fn r5_spawn_does_not_claim_unrelated_agent() {
    let f = Fixture::new();
    let existing = f.spawn("existing");
    let request = request_spawn("existing", "human:alice");
    assert_eq!(
        f.handles
            .spawn_agent_for_request(&request, "request-unrelated")
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    assert!(f.rows("spawn-claims").is_empty());
    assert!(!existing.is_empty());
}

#[test]
fn r5_legacy_claim_cannot_authorize_agent_reuse() {
    let f = Fixture::new();
    let existing = f.spawn("legacy-worker");
    f.state
        .project_store(PROJECT)
        .unwrap()
        .insert(
            "spawn-claims",
            &InsertRecord {
                id: format!("spawn-{}-{PROJECT}-legacy", PROJECT.len()),
                fields: [
                    ("agentId".into(), V::String(existing)),
                    ("actor".into(), V::String("human:alice".into())),
                ]
                .into(),
            },
        )
        .unwrap();
    let request = request_spawn("legacy-worker", "human:alice");
    let error = f
        .handles
        .spawn_agent_for_request(&request, "legacy")
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(
        error.details.get("reason"),
        Some(&V::String("spawn_claim_unverified".into()))
    );
}

#[test]
fn r5_concurrent_same_spawn_request_converges() {
    let f = Fixture::new();
    let gate = std::sync::Arc::new(std::sync::Barrier::new(2));
    let results = std::thread::scope(|scope| {
        let mut threads = Vec::new();
        for _ in 0..2 {
            let handles = f.handles.clone();
            let gate = gate.clone();
            threads.push(scope.spawn(move || {
                let request = request_spawn("race-worker", "human:alice");
                gate.wait();
                handles.spawn_agent_for_request(&request, "same-request")
            }));
        }
        threads
            .into_iter()
            .map(|t| t.join().unwrap().unwrap())
            .collect::<Vec<_>>()
    });
    assert_eq!(
        result_text(&results[0], "id"),
        result_text(&results[1], "id")
    );
    assert_eq!(f.rows("spawn-claims").len(), 1);
}

#[test]
fn r5_spawn_waits_past_one_lock_timeout_slice_then_converges() {
    use spawn_lock::Event::{Acquired, Attempt, Timeout};
    let (events, observed) = std::sync::mpsc::channel();
    let id = Arc::new(std::sync::OnceLock::new());
    let f = Fixture::with_state(|inner| {
        Arc::new(spawn_lock::Observed {
            inner,
            worker: id.clone(),
            events,
            first: std::sync::atomic::AtomicBool::new(true),
            path: format!("locks/project-{PROJECT}.lock").into(),
            timer: None,
        })
    });
    let path = std::path::PathBuf::from(format!("locks/project-{PROJECT}.lock"));
    let held = f
        .state
        .store()
        .acquire_file_lock(&path, &wefton_state_ports::store::default_lock_options())
        .unwrap();
    let handles = f.handles.clone();
    let worker = std::thread::spawn(move || {
        id.set(std::thread::current().id()).unwrap();
        let request = request_spawn("slow-race-worker", "human:alice");
        handles.spawn_agent_for_request(&request, "slow-request")
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    let mut seen = Vec::new();
    for expected in [Attempt, Timeout, Attempt] {
        let Ok(event) =
            observed.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
        else {
            break;
        };
        seen.push(event);
        if seen.last() != Some(&expected) {
            break;
        }
    }
    drop(held);
    let result = worker.join().unwrap();
    assert_eq!(
        seen,
        [Attempt, Timeout, Attempt],
        "expected a real lock retry"
    );
    assert_eq!(observed.try_recv(), Ok(Acquired));
    let result = result.unwrap();
    assert!(!result_text(&result, "id").is_empty());
    assert_eq!(f.rows("spawn-claims").len(), 1);
}

#[test]
fn r5_concurrent_distinct_requests_cannot_share_an_agent() {
    let f = Fixture::new();
    let gate = std::sync::Arc::new(std::sync::Barrier::new(2));
    let results = std::thread::scope(|scope| {
        let mut threads = Vec::new();
        for id in ["request-a", "request-b"] {
            let handles = f.handles.clone();
            let gate = gate.clone();
            threads.push(scope.spawn(move || {
                let request = request_spawn("same-name", "human:alice");
                gate.wait();
                handles.spawn_agent_for_request(&request, id)
            }));
        }
        threads
            .into_iter()
            .map(|t| t.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
    assert_eq!(f.rows("spawn-claims").len(), 1);
    assert_eq!(f.rows("spawn-claim-agents").len(), 1);
}

#[test]
fn ask_retry_binds_named_and_new_task_text() {
    let f = Fixture::new();
    let lead = f.spawn("lead");
    let worker = f.spawn("worker");
    let mut original = f.ask(&worker, &lead, "human:alice", "create");
    let result = f.handles.begin_ask(&original).unwrap();
    let mut named = f.ask(&lead, &worker, "human:alice", "transfer");
    named.task = Some(result_text(&result, "taskId"));
    f.handles.begin_ask(&named).unwrap();
    let snapshot = || [f.rows("runs"), f.rows("tasks"), f.rows("messages")];
    let before = snapshot();
    for request in [&mut named, &mut original] {
        request.text = "check the report".into();
        let error = f.handles.begin_ask(request).unwrap_err();
        assert_eq!(
            error.details["reason"],
            V::String("request_id_reused".into())
        );
        assert_eq!(snapshot(), before);
    }
}

#![cfg(any(target_os = "linux", windows))]
#[allow(dead_code, unused_imports)]
#[path = "../../../lifecycle/tests/it/u_c4_n01_og_lifecycle_support/mod.rs"]
mod ports;

#[path = "retire_agent_real/gag_gates.rs"]
mod gag_gates;

use crate::harness::agent_rig::*;
#[cfg(target_os = "linux")]
use std::path::Path;
use std::{sync::Arc, time::Duration};
use wefton_agents::{
    agent_lifecycle::{self, AgentLifecycle, RetireRequest, SpawnRequest, retire_agent},
    agent_registry,
};
use wefton_feature_ports::compose::{self, BoundService, ServiceSlot};
use wefton_foundation::core_error::{ErrorCode, JsonValue as V};
use wefton_policy_rules::rbac::AgentRole;
use wefton_state_ports::store::{InsertRecord, StatePorts};

struct Fixture {
    _temp: tempfile::TempDir,
    _graph: compose::ServiceGraph,
    state: Arc<wefton_storage::st_store::StorageStatePorts>,
    lifecycle: AgentLifecycle,
}
impl Fixture {
    fn new() -> Self {
        use wefton_storage::{
            st_audit_log::{AuditLogOptions, open_audit_log},
            st_store::{FileStoreOptions, open_file_store, storage_state_ports},
        };
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        std::fs::write(root.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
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
            no_create_worktree: true,
            purpose: None,
            name: Some("worker".into()),
        }
    }
}

fn retire(agent: &str, project: Option<&str>) -> RetireRequest {
    RetireRequest {
        agent: Some(agent.into()),
        actor: "human:alice".into(),
        project_id: project.map(Into::into),
        keep_refs: false,
        keep_state: true,
    }
}
fn spawn(f: &Fixture) -> String {
    agent_lifecycle::spawn_agent(&f.lifecycle, &f.request())
        .unwrap()
        .agent
        .id
}
fn project_row(f: &Fixture, id: &str) -> wefton_state_ports::store::StoredRecord {
    f.state
        .project_store(PROJECT)
        .unwrap()
        .get("agents", id)
        .unwrap()
        .expect("agent row in the project store")
}

#[test]
fn retire_real_store_marks_retired_and_audits() {
    let f = Fixture::new();
    let id = spawn(&f);
    let result = retire_agent(&f.lifecycle, &retire(&id, Some(PROJECT))).unwrap();
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].agent.status, agent_registry::AgentStatus::Retired);
    let row = project_row(&f, &id);
    assert_eq!(row.fields.get("status"), Some(&V::String("RETIRED".into())));
    assert_eq!(
        row.fields.get("retiredBy"),
        Some(&V::String("human:alice".into()))
    );
    assert_eq!(row.fields.get("keepState"), Some(&V::Bool(true)));
    assert!(row.fields.contains_key("retiredAt"));
    assert!(!matches!(f.state.store().get("agents", &id), Ok(Some(_))));
}

#[test]
fn retire_real_store_by_name_and_without_project_id() {
    let f = Fixture::new();
    let id = spawn(&f);
    let result = retire_agent(&f.lifecycle, &retire("worker", Some(PROJECT))).unwrap();
    assert_eq!(result[0].agent.id, id);
    assert_eq!(
        project_row(&f, &id).fields.get("status"),
        Some(&V::String("RETIRED".into()))
    );
    let other = Fixture::new();
    let id = spawn(&other);
    retire_agent(&other.lifecycle, &retire(&id, None)).unwrap();
    assert_eq!(
        project_row(&other, &id).fields.get("status"),
        Some(&V::String("RETIRED".into()))
    );
}

#[test]
fn retire_real_store_twice_is_idempotent() {
    let f = Fixture::new();
    let id = spawn(&f);
    let first = retire_agent(&f.lifecycle, &retire(&id, Some(PROJECT))).unwrap();
    let after_first = project_row(&f, &id);
    let second = retire_agent(&f.lifecycle, &retire(&id, Some(PROJECT))).unwrap();
    assert_eq!(second[0].agent, first[0].agent);
    assert_eq!(project_row(&f, &id), after_first);
}

#[test]
fn retire_real_store_still_refuses_nonhuman() {
    let f = Fixture::new();
    let id = spawn(&f);
    let mut request = retire(&id, Some(PROJECT));
    request.actor = "agent:x".into();
    let err = retire_agent(&f.lifecycle, &request).unwrap_err();
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert_eq!(reason(&err), Some(&V::String("leader_required".into())));
    assert_eq!(
        project_row(&f, &id).fields.get("status"),
        Some(&V::String("IDLE".into()))
    );
}

#[cfg(target_os = "linux")]
#[test]
fn installed_retirement_cleanup_and_retention_use_real_owner_records() {
    use serde_json::Value;
    use std::{fs, time::SystemTime};
    use wefton_storage::st_audit_log::canonical_json;

    let fixture = Fixture::new();
    let root = fixture._temp.path();
    let id = spawn(&fixture);
    let run = |args: &[&str]| {
        let mut command = crate::harness::ext::wefton_command();
        command.args(args);
        if args.first() != Some(&"version") {
            command.arg("--data-dir").arg(root);
        }
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr),
        );
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };

    let version = run(&["version", "--json"]);
    assert!(version["version"].is_string());
    let status = run(&["status", "--json"]);
    assert!(status["retention"][PROJECT]["run_log_days"].is_u64());
    assert!(status["retention"][PROJECT]["temp_days"].is_u64());
    assert_eq!(
        run(&[
            "agent",
            "retire",
            &id,
            "--actor",
            "human:test",
            "--project",
            PROJECT
        ])["status"],
        "RETIRED",
    );
    assert_eq!(
        project_row(&fixture, &id).fields["keepState"],
        V::Bool(false)
    );

    let actor_project = ["--actor", "human:test", "--project", PROJECT];
    let (code, cleanup) = maint(root, &[&["--only", "cleanup"][..], &actor_project].concat());
    assert_eq!(code, Some(0));
    assert_eq!(
        cleanup[0],
        serde_json::json!({"part": "cleanup", "ok": true, "removed": 0, "skipped": 0, "failed": 0})
    );

    let discovery = root.join("discover");
    wefton_testkit::exec_fixture::write_executable(
        &discovery,
        concat!(
            "#!/bin/sh\n",
            r#"printf '%s' '{"models":[{"slug":"fixture-model","display_name":"Fixture Model"}]}'"#,
            "\n"
        )
        .as_bytes(),
        0o755,
    )
    .unwrap();
    let runtimes = root.join("runtimes");
    fs::create_dir_all(&runtimes).unwrap();
    fs::write(
        runtimes.join("registry.json"),
        serde_json::json!({
            "version": 1,
            "runtimes": [{"id": "fixture.cli", "state": "READY", "path": discovery, "spec":
                {"model": {"discover": {"command": ["ignored"], "parser": "slug-json-models"}}}}]
        })
        .to_string(),
    )
    .unwrap();
    let (code, pass) = maint(
        root,
        &[
            &["--only", "prune", "--only", "models", "--no-apply-models"][..],
            &actor_project,
        ]
        .concat(),
    );
    assert_eq!(code, Some(0));
    assert_eq!(pass[0]["pruned"], 0);
    assert_eq!(pass[1]["part"], "models");
    assert_eq!(pass[1]["ok"], true);
    assert_eq!(pass[1]["applied"], false);
    assert!(
        fixture
            .state
            .store()
            .get("model-policy", "policy")
            .unwrap()
            .is_none()
    );
    fs::remove_file(runtimes.join("registry.json")).unwrap();

    let replies = root.join("replies");
    fs::create_dir_all(&replies).unwrap();
    let reply = replies.join("expired.reply");
    let file = fs::File::create(&reply).unwrap();
    file.set_modified(SystemTime::now() - Duration::from_secs(4000 * 86_400))
        .unwrap();
    drop(file);
    fs::write(
        reply.with_extension("json"),
        serde_json::json!({"projectId": PROJECT, "agentId": id, "state": "done"}).to_string(),
    )
    .unwrap();

    let (code, prune) = maint(root, &[&["--only", "prune"][..], &actor_project].concat());
    assert_eq!(code, Some(0));
    assert_eq!(prune[0]["pruned"], 1);
    assert!(!reply.exists());
    let store = fixture.state.project_store(PROJECT).unwrap();
    let intents = store.list("retention-intents", &|_| true).unwrap();
    let [intent] = intents.as_slice() else {
        panic!("expected one retention intent, got {intents:?}");
    };
    let json = |value: &V| serde_json::from_str::<Value>(&canonical_json(value)).unwrap();
    let rules = json(&intent.fields["categoryRules"]);
    assert_eq!(rules["replies"]["rule"], "run_log_days");
    assert_eq!(
        rules["replies"]["days"],
        status["retention"][PROJECT]["run_log_days"]
    );
    let outcome = store
        .get("retention-outcomes", &intent.id)
        .unwrap()
        .unwrap();
    assert_eq!(
        outcome.fields["removed"],
        V::Array(vec![V::String("replies/expired.reply".into())]),
    );

    let events = fixture.state.audit().read_since(0, &mut |_| {}).unwrap();
    let scoped = |action| {
        events
            .iter()
            .find(|event| event.action == action && event.scope == V::String(PROJECT.into()))
            .unwrap()
    };
    let data = |event: &wefton_state_ports::audit::AuditRecord| json(&event.data);
    assert!(
        events
            .iter()
            .any(|event| { event.action == "agent.retire" && data(event)["agentId"] == id })
    );
    assert_eq!(data(scoped("cleanup.retry"))["removed"], 0);
    assert_eq!(data(scoped("maintenance.pass"))["gate"], "MAINT");
    assert_eq!(data(scoped("maintenance.pass"))["actor"], "human:test");
    let summaries: Vec<_> = events
        .iter()
        .filter(|event| {
            event.action == "retention.summary" && event.scope == V::String(PROJECT.into())
        })
        .map(data)
        .collect();
    assert_eq!(summaries.len(), 2);
    assert_eq!(summaries[0]["trigger"], "maintenance");
    assert_eq!(summaries[1]["trigger"], "maintenance");
    assert_eq!(summaries[1]["categories"]["replies"]["pruned"], 1);
    assert_eq!(summaries[1]["categories"]["runs"]["countBefore"], 0);
    assert_eq!(summaries[1]["categories"]["temp"]["countBefore"], 0);
    assert_eq!(run(&["version", "--json"]), version);
    let mut after_status = run(&["status", "--json"]);
    let mut before_status = status;
    assert!(after_status["resources"].is_string());
    assert!(before_status["resources"].is_string());
    assert!(
        after_status
            .as_object_mut()
            .unwrap()
            .remove("storage")
            .is_some()
    );
    assert!(
        before_status
            .as_object_mut()
            .unwrap()
            .remove("storage")
            .is_some()
    );
    after_status.as_object_mut().unwrap().remove("resources");
    before_status.as_object_mut().unwrap().remove("resources");
    // Retirement changes the visible seats: the worker is listed
    // before and gone after.
    let after_seats = after_status
        .as_object_mut()
        .unwrap()
        .remove("seats")
        .unwrap_or(serde_json::Value::Null);
    let before_seats = before_status
        .as_object_mut()
        .unwrap()
        .remove("seats")
        .unwrap_or(serde_json::Value::Null);
    assert_eq!(after_status, before_status);
    assert_eq!(before_seats.as_array().map(Vec::len), Some(1));
    assert_eq!(before_seats[0]["agent"], "worker");
    assert!(after_seats.is_null() || after_seats == serde_json::json!([]));
}

#[cfg(target_os = "linux")]
fn maint(root: &Path, args: &[&str]) -> (Option<i32>, Vec<serde_json::Value>) {
    let (code, lines, _) = maint_env(root, args, "en");
    (code, lines)
}

#[cfg(target_os = "linux")]
fn maint_env(
    root: &Path,
    args: &[&str],
    lang: &str,
) -> (Option<i32>, Vec<serde_json::Value>, String) {
    let output = crate::harness::ext::wefton_command()
        .arg("maintenance")
        .args(args)
        .arg("--data-dir")
        .arg(root)
        .env("WEFTON_LANG", lang)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let lines = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| {
            serde_json::from_str(line).unwrap_or_else(|_| panic!("{line} / stderr: {stderr}"))
        })
        .collect();
    (output.status.code(), lines, stderr)
}

#[cfg(target_os = "linux")]
fn ready_runtime(root: &Path, body: &str) {
    let discovery = root.join("discover");
    let body = format!("#!/bin/sh\n{body}\n");
    wefton_testkit::exec_fixture::write_executable(&discovery, body.as_bytes(), 0o755).unwrap();
    let runtimes = root.join("runtimes");
    std::fs::create_dir_all(&runtimes).unwrap();
    std::fs::write(
        runtimes.join("registry.json"),
        serde_json::json!({
            "version": 1,
            "runtimes": [{"id": "fixture.cli", "state": "READY", "path": discovery, "spec":
                {"model": {"discover": {"command": ["ignored"], "parser": "slug-json-models"}}}}]
        })
        .to_string(),
    )
    .unwrap();
}

#[cfg(target_os = "linux")]
const ONE_MODEL: &str =
    r#"printf '%s' '{"models":[{"slug":"fixture-model","display_name":"Fixture Model"}]}'"#;

#[cfg(target_os = "linux")]
fn retired_with_leftovers(fixture: &Fixture) -> (String, std::path::PathBuf) {
    let id = spawn(fixture);
    let mut request = retire(&id, Some(PROJECT));
    request.keep_state = false;
    retire_agent(&fixture.lifecycle, &request).unwrap();
    let root = fixture._temp.path();
    std::fs::create_dir_all(root.join("plugin-state/fixture.cli").join(&id)).unwrap();
    let replies = root.join("replies");
    std::fs::create_dir_all(&replies).unwrap();
    let reply = replies.join("expired.reply");
    let file = std::fs::File::create(&reply).unwrap();
    file.set_modified(std::time::SystemTime::now() - Duration::from_secs(4000 * 86_400))
        .unwrap();
    drop(file);
    std::fs::write(
        reply.with_extension("json"),
        serde_json::json!({"projectId": PROJECT, "agentId": id, "state": "done"}).to_string(),
    )
    .unwrap();
    (id, reply)
}

#[cfg(target_os = "linux")]
fn pass_events(fixture: &Fixture) -> Vec<wefton_state_ports::audit::AuditRecord> {
    fixture
        .state
        .audit()
        .read_since(0, &mut |_| {})
        .unwrap()
        .into_iter()
        .filter(|event| event.action == "maintenance.pass")
        .collect()
}

#[cfg(target_os = "linux")]
fn data_text(event: &wefton_state_ports::audit::AuditRecord, key: &str) -> Option<String> {
    match &event.data {
        V::Object(data) => match data.get(key) {
            Some(V::String(value)) => Some(value.clone()),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(target_os = "linux")]
#[path = "retire_agent_real/commands.rs"]
mod commands;

#[cfg(target_os = "linux")]
#[path = "retire_agent_real/maintenance.rs"]
mod maintenance;

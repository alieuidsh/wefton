//! Retiring an agent through the real `agent retire` command leaves display
//! state alone: liveness comes from the session scope's processes, so a
//! retired agent with no live display reads as stopped, and a sibling
//! agent's state file is untouched.

#![cfg(target_os = "linux")]

#[allow(dead_code, unused_imports)]
#[path = "../../../lifecycle/tests/it/u_c4_n01_og_lifecycle_support/mod.rs"]
mod ports;

use crate::harness::agent_rig::*;
use std::sync::Arc;
use std::time::Duration;
use wefton_agents::{
    agent_lifecycle::{self, AgentLifecycle, SpawnRequest},
    agent_registry,
};
use wefton_feature_ports::compose::{self, BoundService, ServiceSlot};
use wefton_foundation::core_error::JsonValue as V;
use wefton_policy_rules::rbac::AgentRole;
use wefton_state_ports::store::{InsertRecord, StatePorts};

struct Fixture {
    _temp: tempfile::TempDir,
    _graph: compose::ServiceGraph,
    root: std::path::PathBuf,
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
        std::fs::write(
            root.join("context.json"),
            r#"{"answers":{"variant":"desktop"}}"#,
        )
        .unwrap();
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
            root,
            lifecycle,
        }
    }
}

fn spawn_named(fixture: &Fixture, name: &str) -> String {
    agent_lifecycle::spawn_agent(
        &fixture.lifecycle,
        &SpawnRequest {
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
            name: Some(name.into()),
        },
    )
    .unwrap()
    .agent
    .id
}

/// A stale display state file from an older release (dead pids, gone
/// scope): the host reads nothing from the agent's folder anymore, so it
/// must not move host status either way.
fn write_stale_state(data: &std::path::Path, agent: &str) -> std::path::PathBuf {
    let leaf = data.join("agent-state").join(agent).join("codex");
    std::fs::create_dir_all(&leaf).unwrap();
    let file = leaf.join("desktop-session.json");
    std::fs::write(
        &file,
        serde_json::json!({
            "display": ":97",
            "display_number": 97,
            "xvfb_pid": 4000000001u64,
            "xvfb_start": 1u64,
            "cgroup": "/sys/fs/cgroup/wefton-test-nonexistent",
        })
        .to_string(),
    )
    .unwrap();
    file
}

fn host_display(data: &std::path::Path) -> (String, String, bool) {
    let display = wefton_isolation_backends::desktop_launch::read_session_display(data);
    (
        wefton_isolation_backends::desktop_launch::decision_name(display.decision).to_owned(),
        display.reason,
        display.session_alive,
    )
}

#[test]
fn retire_agent_leaves_host_display_state_alone() {
    let fixture = Fixture::new();
    let retired = spawn_named(&fixture, "worker-a");
    let sibling = spawn_named(&fixture, "worker-b");
    assert_ne!(retired, sibling);
    write_stale_state(&fixture.root, &retired);
    let sibling_file = write_stale_state(&fixture.root, &sibling);
    // Nothing launched here: no session recorded, whatever the agent's
    // folder claims.
    assert_eq!(
        host_display(&fixture.root),
        (
            "disabled".to_owned(),
            "no_session_recorded".to_owned(),
            false
        )
    );

    // Production path: the real `agent retire` command against this data
    // folder (two agents share it).
    let out = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args([
            "agent",
            "retire",
            &retired,
            "--project",
            PROJECT,
            "--actor",
            "human:test",
            "--data-dir",
            fixture.root.to_str().unwrap(),
        ])
        .output()
        .expect("run agent retire");
    assert!(
        out.status.success(),
        "retire failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    // Retire manages the registry, not the display: the sibling's file is
    // untouched and the host display state does not move.
    assert!(
        sibling_file.is_file(),
        "sibling display state disturbed by a foreign agent retire"
    );
    assert_eq!(
        host_display(&fixture.root),
        (
            "disabled".to_owned(),
            "no_session_recorded".to_owned(),
            false
        )
    );
}

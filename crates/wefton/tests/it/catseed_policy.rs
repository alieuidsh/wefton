//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use wefton_contracts::child_env::ChildEnvironment;
use wefton_contracts::turn_contract::{CancellationRequest, CancellationState};
use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_models::models_catalog::DiscoveredEntry;
use wefton_models::models_sync_exec::{
    AcpSessionProbe, DiscoveryExecutor, sync, sync_setup_with_options, sync_with_options,
};
use wefton_state_ports::store::StatePorts;
use wefton_storage::{
    st_audit_log::{AuditLogOptions, open_audit_log},
    st_store::{FileStoreOptions, open_file_store, storage_state_ports},
};
use wefton_transports::captured_child::{
    CaptureObserver, CaptureOutcome, CaptureRequest, TransportEventMark, run_captured,
};

struct Harness {
    _temp: tempfile::TempDir,
    root: PathBuf,
    state: Arc<dyn StatePorts>,
    registry: wefton_plugins::registry::PluginRegistry,
    script: PathBuf,
}

impl Harness {
    fn new() -> Self {
        Self::in_dir(tempfile::tempdir().unwrap())
    }

    fn in_dir(temp: tempfile::TempDir) -> Self {
        let root = temp.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("runtimes")).unwrap();
        let state: Arc<dyn StatePorts> = Arc::new(storage_state_ports(
            open_file_store(FileStoreOptions {
                dir: root.clone(),
                lock_timeout: Duration::from_secs(2),
                max_cache_bytes: 0,
            }),
            open_audit_log(AuditLogOptions {
                file: root.join("audit.log"),
                lock_timeout: Duration::from_secs(2),
                max_segment_bytes: 4096,
            }),
            Box::new(wefton_host_state::fs_boundary::host_filesystem_adapter(&root).unwrap()),
            Box::new(
                wefton_host_state::signin_store::host_credential_store(&root, vec![]).unwrap(),
            ),
        ));
        let registry = wefton_plugins::registry::plugin_registry(state.clone());
        let script = root.join("discover");
        Self {
            _temp: temp,
            root,
            state,
            registry,
            script,
        }
    }

    fn write_registry(&self, state_name: &str) {
        let json = format!(
            r#"{{"version":1,"runtimes":[{{"id":"fixture.cli","state":"{state_name}","path":"{}","spec":{{"model":{{"discover":{{"command":["ignored"],"parser":"slug-json-models"}}}}}}}}]}}"#,
            self.script.display()
        );
        std::fs::write(self.root.join("runtimes/registry.json"), json).unwrap();
    }

    fn write_script(&self, body: &str) {
        let body = format!("#!/bin/sh\n{body}\n");
        wefton_testkit::exec_fixture::write_executable(&self.script, body.as_bytes(), 0o755)
            .unwrap();
    }

    fn hold_script(&self) {
        let root = self.root.to_str().unwrap().replace('\'', "'\\''");
        self.write_script(&format!(
            "n=0; while [ -d '{root}' ] && [ \"$n\" -lt 36000 ]; do /bin/sleep 0.1; n=$((n + 1)); done"
        ));
    }

    fn executor(&self, environment: ChildEnvironment) -> DiscoveryExecutor {
        DiscoveryExecutor {
            clock: Arc::new(wefton_process::clock::NativeClock),
            process: Arc::new(wefton_process::tree_supervision::native_tree_supervisor(
                false,
            )),
            capture: wefton::n01_commands::discovery_capture(),
            environment,
            cwd: self.root.clone(),
            data_dir: self.root.clone(),
            acp_session: None,
        }
    }

    fn policy_row(&self) -> Option<wefton_state_ports::store::StoredRecord> {
        self.state.store().get("model-policy", "policy").unwrap()
    }
}

fn reason_of(error: &WeftonError) -> Option<&str> {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => Some(reason.as_str()),
        _ => None,
    }
}

fn assert_no_row(harness: &Harness) {
    assert!(harness.policy_row().is_none());
}

mod agy;
mod muse;
mod runtime_upgrade;

#[test]
fn agy_uses_the_cli_default_only_after_admission() {
    let h = Harness::new();
    h.write_script(
        "test \"$1\" = models || exit 1; printf 'gemini-4-neon-high\tGemini Neon (High)\\n'",
    );
    let shipped: serde_json::Value =
        serde_json::from_str(include_str!("../../../../assets/runtimes/registry.json")).unwrap();
    let agy = shipped["runtimes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["metadata"]["id"] == "google.agy")
        .unwrap();
    for state in ["DISCOVERED", "READY"] {
        let registry = serde_json::json!({"version": 1, "runtimes": [{"id": "google.agy", "state": state, "path": h.script, "spec": agy["spec"]}]});
        std::fs::write(h.root.join("runtimes/registry.json"), registry.to_string()).unwrap();
        let result = sync(
            "human:tester",
            h.state.as_ref(),
            &h.registry,
            &h.executor(ChildEnvironment::new()),
        );
        if state != "READY" {
            assert!(result.is_err());
            assert_no_row(&h);
            continue;
        }
        let result = result.unwrap();
        assert!(result.applied, "{:?}", result.error);
        let policy = wefton_model_rules::model_policy::decode_model_policy(&JsonValue::Object(
            h.policy_row().unwrap().fields,
        ))
        .unwrap();
        let model = policy.catalog.iter().find(|row| row.cli == "agy").unwrap();
        assert_eq!(model.cli_id.as_deref(), Some("gemini-4-neon-high"));
        assert!(
            model.efforts.is_empty(),
            "a lone suffix is not an effort list"
        );
    }
}

#[test]
fn catseed_sync_idempotent() {
    let h = Harness::new();
    h.write_script(
        r#"printf '%s' '{"models":[{"slug":"fixture-one","display_name":"Fixture One"},{"slug":"fixture-two","display_name":"Fixture Two"},{"slug":"fixture-hidden","visibility":"hide"}]}'"#,
    );
    h.write_registry("READY");
    let executor = h.executor(ChildEnvironment::new());

    let first = sync("human:tester", h.state.as_ref(), &h.registry, &executor).unwrap();
    assert!(first.applied);
    assert_eq!(first.counts.added, 2);
    assert_eq!(h.policy_row().unwrap().version, 1);

    let second = sync("human:tester", h.state.as_ref(), &h.registry, &executor).unwrap();
    assert!(second.applied);
    assert_eq!(second.counts.added, 0);
    assert_eq!(second.counts.updated, 0);
    assert_eq!(second.counts.unchanged, 2);

    let row = h.policy_row().unwrap();
    assert_eq!(row.version, 2);
    let policy =
        wefton_model_rules::model_policy::decode_model_policy(&JsonValue::Object(row.fields))
            .unwrap();
    wefton_model_rules::model_policy::validate_model_policy(&policy).unwrap();
    assert_eq!(policy.catalog.len(), 2);
    assert!(policy.assignments.leader.is_none());

    let registry_path = h.root.join("runtimes/registry.json");
    let registry = std::fs::read_to_string(&registry_path).unwrap();
    std::fs::write(
        &registry_path,
        registry.replace("fixture.cli", "fixture.other"),
    )
    .unwrap();
    assert!(
        sync("human:tester", h.state.as_ref(), &h.registry, &executor)
            .unwrap()
            .applied
    );
    for (runtime, expected) in [("fixture.cli", 2), ("fixture.other", 1)] {
        let receipt = h
            .state
            .store()
            .get("runtime-model-lists", runtime)
            .unwrap()
            .unwrap();
        assert_eq!(receipt.version, expected, "{runtime}");
    }
}

#[test]
fn catseed_timeout_coded_refusal_no_row() {
    let h = Harness::new();
    h.hold_script();
    h.write_registry("READY");
    let executor = h.executor(ChildEnvironment::new());

    let error = sync_with_options(
        "human:tester",
        h.state.as_ref(),
        &h.registry,
        &executor,
        true,
        Duration::from_millis(20),
    )
    .unwrap_err();
    assert_eq!(reason_of(&error), Some("exec_timeout"));
    assert_eq!(
        error.details.get("deadline"),
        Some(&JsonValue::String("run".into()))
    );
    assert_no_row(&h);
}

#[test]
fn catseed_output_cap_refused() {
    let h = Harness::new();
    h.write_script("exec /usr/bin/yes 1234567890");
    h.write_registry("READY");
    let executor = h.executor(ChildEnvironment::new());

    let error = sync("human:tester", h.state.as_ref(), &h.registry, &executor).unwrap_err();
    assert_eq!(reason_of(&error), Some("exec_output_too_large"));
    assert_no_row(&h);
}

#[test]
fn csd_l3_spawn_error_is_exec_failed() {
    let h = Harness::new();
    h.write_registry("READY");
    let executor = h.executor(ChildEnvironment::new());
    let error = sync("human:tester", h.state.as_ref(), &h.registry, &executor).unwrap_err();
    assert_eq!(reason_of(&error), Some("exec_failed"));
    assert_no_row(&h);
}

#[test]
fn catseed_nonzero_exit_refused() {
    let h = Harness::new();
    h.write_script("echo '  failure detail  ' >&2\nexit 3");
    h.write_registry("READY");
    let executor = h.executor(ChildEnvironment::new());

    let error = sync("human:tester", h.state.as_ref(), &h.registry, &executor).unwrap_err();
    assert_eq!(reason_of(&error), Some("exec_failed"));
    assert!(
        error.message.ends_with("failure detail"),
        "{}",
        error.message
    );
    assert_no_row(&h);
}

#[test]
fn catseed_bad_output_refused_and_preserves_existing_catalog() {
    let h = Harness::new();
    h.write_script("printf 'not-json'");
    h.write_registry("READY");
    let executor = h.executor(ChildEnvironment::new());

    let error = sync("human:tester", h.state.as_ref(), &h.registry, &executor).unwrap_err();
    assert_eq!(reason_of(&error), Some("parse_failed"));
    assert_no_row(&h);

    h.write_script(r#"printf '%s' '{"models":[]}'"#);
    let empty_err = sync("human:tester", h.state.as_ref(), &h.registry, &executor).unwrap_err();
    assert_eq!(reason_of(&empty_err), Some("parse_failed"));
    assert_no_row(&h);

    h.write_script(
        r#"printf '%s' '{"models":[{"slug":"fixture-keep","display_name":"Fixture Keep"}]}'"#,
    );
    assert!(
        sync("human:tester", h.state.as_ref(), &h.registry, &executor)
            .unwrap()
            .applied
    );
    h.write_script("printf 'corrupt'");
    let after_err = sync("human:tester", h.state.as_ref(), &h.registry, &executor).unwrap_err();
    assert_eq!(reason_of(&after_err), Some("parse_failed"));
    let row = h.policy_row().unwrap();
    assert_eq!(row.version, 1);
    let policy =
        wefton_model_rules::model_policy::decode_model_policy(&JsonValue::Object(row.fields))
            .unwrap();
    assert_eq!(policy.catalog.len(), 1);
    assert_eq!(policy.catalog[0].cli_id.as_deref(), Some("fixture-keep"));
}

#[test]
fn catseed_agent_actor_refused() {
    let h = Harness::new();
    let marker = h.root.join("executed.marker");
    h.write_script(&format!(
        "touch '{}'\nprintf '%s' '{{\"models\":[{{\"slug\":\"child-alpha\",\"display_name\":\"Child Alpha\"}}]}}'",
        marker.display()
    ));
    h.write_registry("READY");
    let executor = h.executor(ChildEnvironment::new());

    let error = sync("agent:a1", h.state.as_ref(), &h.registry, &executor).unwrap_err();
    assert_eq!(reason_of(&error), Some("actor_not_human"));
    assert!(
        !Path::new(&marker).exists(),
        "script must not run for agent actor"
    );
    assert_no_row(&h);

    let cli = crate::harness::ext::wefton_command()
        .args([
            "maintenance",
            "--only",
            "models",
            "--actor",
            "agent:a1",
            "--data-dir",
        ])
        .arg(&h.root)
        .output()
        .unwrap();
    assert!(!cli.status.success());
    assert!(
        !Path::new(&marker).exists(),
        "CLI must not run script for agent actor"
    );
    assert_no_row(&h);
}

#[test]
fn catseed_runtime_not_ready_refused() {
    let h = Harness::new();
    h.write_script(
        r#"printf '%s' '{"models":[{"slug":"fixture-one","display_name":"Fixture One"}]}'"#,
    );
    h.write_registry("INSTALLED");
    let executor = h.executor(ChildEnvironment::new());

    let error = sync("human:tester", h.state.as_ref(), &h.registry, &executor).unwrap_err();
    assert_eq!(reason_of(&error), Some("runtime_not_ready"));
    assert_no_row(&h);
}

#[test]
fn catseed_child_env_has_no_secrets() {
    let h = Harness::new();
    let env_file = h.root.join("child.env");
    h.write_script(&format!(
        "env > '{}'\nprintf '%s' '{{\"models\":[{{\"slug\":\"env-alpha\",\"display_name\":\"Env Alpha\"}}]}}'",
        env_file.display()
    ));
    h.write_registry("READY");
    let env = ChildEnvironment::from([
        ("WEFTON_TEST_SECRET".to_owned(), "hidden".to_owned()),
        ("API_TOKEN".to_owned(), "hidden".to_owned()),
        ("OPENAI_API_KEY".to_owned(), "sk-secret".to_owned()),
        ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
    ]);
    let executor = h.executor(env);

    assert!(
        sync("human:tester", h.state.as_ref(), &h.registry, &executor)
            .unwrap()
            .applied
    );
    let captured = std::fs::read_to_string(&env_file).unwrap();
    for forbidden in [
        "WEFTON_TEST_SECRET",
        "API_TOKEN",
        "OPENAI_API_KEY",
        "hidden",
        "sk-secret",
    ] {
        assert!(
            !captured.contains(forbidden),
            "leaked {forbidden} in:\n{captured}"
        );
    }
}

const GOPS_PROJECT: &str = "project_00000000000000000000000000000b14";

fn seed_agents(h: &Harness) {
    use wefton_state_ports::store::InsertRecord;
    let text = |value: &str| JsonValue::String(value.into());
    std::fs::create_dir_all(h.root.join("locks")).unwrap();
    std::fs::create_dir_all(h.root.join("projects").join(GOPS_PROJECT).join("locks")).unwrap();
    h.state
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: GOPS_PROJECT.into(),
                fields: [("name".into(), text("gops"))].into(),
            },
        )
        .unwrap();
    for (id, role) in [("lead", "leader"), ("work", "worker")] {
        h.state
            .project_store(GOPS_PROJECT)
            .unwrap()
            .insert(
                "agents",
                &InsertRecord {
                    id: id.into(),
                    fields: [
                        ("projectId".into(), text(GOPS_PROJECT)),
                        ("role".into(), text(role)),
                        ("status".into(), text("IDLE")),
                    ]
                    .into(),
                },
            )
            .unwrap();
    }
}

fn sync_events(h: &Harness) -> Vec<(String, JsonValue)> {
    h.state
        .audit()
        .read_since(0, &mut |_| {})
        .unwrap()
        .into_iter()
        .filter(|record| record.action == "models.sync")
        .map(|record| (record.actor, record.data))
        .collect()
}

fn field<'a>(data: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    match data {
        JsonValue::Object(map) => map.get(key),
        _ => None,
    }
}

#[test]
fn gops_models_leader_agent_passes_and_audits() {
    use wefton_foundation::core_error::JsonNumber;
    let h = Harness::new();
    seed_agents(&h);
    h.write_script(
        r#"printf '%s' '{"models":[{"slug":"fixture-one","display_name":"Fixture One"}]}'"#,
    );
    h.write_registry("READY");
    let executor = h.executor(ChildEnvironment::new());

    let agent = sync("agent:lead", h.state.as_ref(), &h.registry, &executor).unwrap();
    assert!(agent.applied);
    assert_eq!(agent.counts.added, 1);
    assert_eq!(h.policy_row().unwrap().version, 1);
    let human = sync("human:tester", h.state.as_ref(), &h.registry, &executor).unwrap();
    assert!(human.applied);

    let events = sync_events(&h);
    let actors: Vec<&str> = events.iter().map(|(actor, _)| actor.as_str()).collect();
    assert_eq!(actors, vec!["agent:lead", "human:tester"]);
    for (_, data) in &events {
        assert_eq!(field(data, "gate"), Some(&JsonValue::String("B14".into())));
        assert_eq!(
            field(data, "outcome"),
            Some(&JsonValue::String("applied".into()))
        );
    }
    let unsigned = |n| JsonValue::Number(JsonNumber::Unsigned(n));
    assert_eq!(
        field(&events[0].1, "catalogRevisionBefore"),
        Some(&JsonValue::Null)
    );
    assert_eq!(
        field(&events[0].1, "catalogRevisionAfter"),
        Some(&unsigned(1))
    );
    assert_eq!(
        field(&events[1].1, "catalogRevisionBefore"),
        Some(&unsigned(1))
    );
    assert_eq!(
        field(&events[1].1, "catalogRevisionAfter"),
        Some(&unsigned(2))
    );
}

#[test]
fn gops_models_worker_agent_refused() {
    let h = Harness::new();
    seed_agents(&h);
    let marker = h.root.join("executed.marker");
    h.write_script(&format!(
        "touch '{}'\nprintf '%s' '{{\"models\":[{{\"slug\":\"child-alpha\",\"display_name\":\"Child Alpha\"}}]}}'",
        marker.display()
    ));
    h.write_registry("READY");
    let executor = h.executor(ChildEnvironment::new());
    for actor in ["agent:work", "agent:ghost", "agent:", "agent: ", "lead"] {
        let error = sync(actor, h.state.as_ref(), &h.registry, &executor).unwrap_err();
        assert_eq!(reason_of(&error), Some("actor_not_human"), "{actor}");
        assert_eq!(
            error.code,
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "{actor}"
        );
    }
    assert!(!marker.exists(), "a refused actor never runs discovery");
    assert_no_row(&h);
    assert!(sync_events(&h).is_empty());
}

#[test]
fn gops_models_failed_sync_by_agent_audited_without_row() {
    let h = Harness::new();
    seed_agents(&h);
    h.write_script("echo 'boom' >&2\nexit 3");
    h.write_registry("READY");
    let executor = h.executor(ChildEnvironment::new());
    let error = sync("agent:lead", h.state.as_ref(), &h.registry, &executor).unwrap_err();
    assert_eq!(reason_of(&error), Some("exec_failed"));
    assert_no_row(&h);
    let events = sync_events(&h);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].0, "agent:lead");
    assert_eq!(
        field(&events[0].1, "outcome"),
        Some(&JsonValue::String("failed".into()))
    );
    assert_eq!(
        field(&events[0].1, "reason"),
        Some(&JsonValue::String("exec_failed".into()))
    );
    assert_eq!(
        field(&events[0].1, "gate"),
        Some(&JsonValue::String("B14".into()))
    );
}

struct SlowSpawn {
    inner: Arc<dyn wefton_execution_ports::process::ProcessPort>,
    delay: Duration,
}

impl wefton_execution_ports::process::ProcessPort for SlowSpawn {
    fn spawn_owned(
        &self,
        request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> wefton_execution_ports::process::SpawnOutcome {
        std::thread::sleep(self.delay);
        if self.delay >= Duration::from_millis(request.deadline.remaining_ms) {
            return wefton_execution_ports::process::SpawnOutcome::Uncertain {
                token: wefton_execution_ports::process::SpawnReconcileToken(
                    "test-slow-spawn".into(),
                ),
                root_pid: None,
            };
        }
        self.inner.spawn_owned(request)
    }
    fn spawn(
        &self,
        request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<wefton_execution_ports::process::ChildHandle, WeftonError> {
        self.inner.spawn(request)
    }
    fn spawn_detached(
        &self,
        request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError> {
        self.inner.spawn_detached(request)
    }
    fn wait_exit(
        &self,
        tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<Option<wefton_execution_ports::process::ChildExit>, WeftonError> {
        self.inner.wait_exit(tree, deadline)
    }
    fn check_fresh_identity(
        &self,
        request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult, WeftonError> {
        self.inner.check_fresh_identity(request)
    }
    fn sample_activity(
        &self,
        tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        self.inner.sample_activity(tree)
    }
    fn close_tree(
        &self,
        request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
        self.inner.close_tree(request)
    }
}

#[test]
fn csd_slow_spawn_run_timeout() {
    let h = Harness::new();
    h.hold_script();
    h.write_registry("READY");
    let mut executor = h.executor(ChildEnvironment::new());
    executor.process = Arc::new(SlowSpawn {
        inner: executor.process.clone(),
        delay: Duration::from_millis(200),
    });
    let error = sync_with_options(
        "human:tester",
        h.state.as_ref(),
        &h.registry,
        &executor,
        true,
        Duration::from_millis(20),
    )
    .unwrap_err();
    assert_eq!(reason_of(&error), Some("exec_timeout"));
    assert_eq!(
        error.details.get("deadline"),
        Some(&JsonValue::String("run".into()))
    );
    assert_no_row(&h);

    h.write_script(r#"printf '%s' '{"models":[{"slug":"fast","display_name":"Fast"}]}'"#);
    executor.process = Arc::new(SlowSpawn {
        inner: h.executor(ChildEnvironment::new()).process,
        delay: Duration::from_millis(600),
    });
    let summary = sync_with_options(
        "human:tester",
        h.state.as_ref(),
        &h.registry,
        &executor,
        true,
        Duration::from_millis(500),
    )
    .unwrap();
    assert!(summary.applied);
}

#[test]
fn csd_l12_second_runtime_failure_leaves_catalog_unchanged() {
    let h = Harness::new();
    let one = h.root.join("discover-one");
    let two = h.root.join("discover-two");
    for (script, body) in [
        (
            &one,
            "#!/bin/sh\nprintf '%s' '{\"models\":[{\"slug\":\"first\",\"display_name\":\"First\"}]}'\n",
        ),
        (&two, "#!/bin/sh\necho boom >&2\nexit 3\n"),
    ] {
        wefton_testkit::exec_fixture::write_executable(script, body.as_bytes(), 0o755).unwrap();
    }
    std::fs::write(
        h.root.join("runtimes/registry.json"),
        format!(
            r#"{{"version":1,"runtimes":[{{"id":"one.cli","state":"READY","path":"{one}","spec":{{"model":{{"discover":{{"command":["ignored"],"parser":"slug-json-models"}}}}}}}},{{"id":"two.cli","state":"READY","path":"{two}","spec":{{"model":{{"discover":{{"command":["ignored"],"parser":"slug-json-models"}}}}}}}}]}}"#,
            one = one.display(),
            two = two.display()
        ),
    )
    .unwrap();
    let executor = h.executor(ChildEnvironment::new());
    let before = h.policy_row().map(|row| row.version);
    let error = sync_with_options(
        "human:tester",
        h.state.as_ref(),
        &h.registry,
        &executor,
        true,
        Duration::from_secs(10),
    )
    .unwrap_err();
    assert_eq!(reason_of(&error), Some("exec_failed"));
    assert_eq!(before, h.policy_row().map(|row| row.version));
    assert_no_row(&h);
}

fn write_two_runtime_registry(harness: &Harness, one_body: &str, two_body: &str) {
    let one = harness.root.join("discover-one");
    let two = harness.root.join("discover-two");
    for (script, body) in [(&one, one_body), (&two, two_body)] {
        wefton_testkit::exec_fixture::write_executable(
            script,
            format!("#!/bin/sh\n{body}\n").as_bytes(),
            0o755,
        )
        .unwrap();
    }
    std::fs::write(
        harness.root.join("runtimes/registry.json"),
        format!(
            r#"{{"version":1,"runtimes":[{{"id":"alpha.one","state":"READY","path":"{one}","spec":{{"model":{{"discover":{{"command":["ignored"],"parser":"slug-json-models"}}}}}}}},{{"id":"beta.two","state":"READY","path":"{two}","spec":{{"model":{{"discover":{{"command":["ignored"],"parser":"slug-json-models"}}}}}}}}]}}"#,
            one = one.display(),
            two = two.display()
        ),
    )
    .unwrap();
}

fn catalog_cli_ids(harness: &Harness) -> Vec<(String, String, bool)> {
    let row = harness.policy_row().expect("setup sync writes the policy");
    let policy =
        wefton_model_rules::model_policy::decode_model_policy(&JsonValue::Object(row.fields))
            .unwrap();
    policy
        .catalog
        .iter()
        .map(|entry| {
            (
                entry.cli.clone(),
                entry.cli_id.clone().unwrap_or_default(),
                entry.available != Some(false),
            )
        })
        .collect()
}

fn runtime_row<'a>(
    summary: &'a wefton_feature_ports::models::ModelSyncSummary,
    runtime: &str,
) -> &'a wefton_feature_ports::models::RuntimeSyncOutcome {
    summary
        .runtimes
        .iter()
        .find(|row| row.runtime == runtime)
        .unwrap_or_else(|| panic!("no {runtime} row: {:?}", summary.runtimes))
}

const SETUP_GOOD_ONE: &str =
    r#"printf '%s' '{"models":[{"slug":"first","display_name":"First"}]}'"#;
const SETUP_GOOD_TWO: &str =
    r#"printf '%s' '{"models":[{"slug":"second","display_name":"Second"}]}'"#;

/// Setup's contract answers per program. The good
/// program's rows are written while the exit-3 program is that
/// program's failed row, never the sync's error.
#[test]
fn setup_sync_good_written_beside_broken_exit() {
    let h = Harness::new();
    write_two_runtime_registry(&h, SETUP_GOOD_ONE, "echo boom >&2\nexit 3");
    let summary = sync_setup_with_options(
        "human:tester",
        h.state.as_ref(),
        &h.registry,
        &h.executor(ChildEnvironment::new()),
        true,
        Duration::from_secs(10),
    )
    .unwrap();
    assert!(summary.applied, "{:?}", summary.error);
    assert_eq!(summary.counts.failed, 1);
    let one = runtime_row(&summary, "alpha.one");
    assert_eq!(one.status, "probed");
    let two = runtime_row(&summary, "beta.two");
    assert_eq!(two.status, "failed");
    assert_eq!(two.reason.as_deref(), Some("exec_failed"));
    let error = summary.error.expect("the failed program is still told");
    assert!(error.contains("beta.two"), "{error}");
    assert!(!error.contains("alpha.one"), "{error}");
    let catalog = catalog_cli_ids(&h);
    assert!(
        catalog
            .iter()
            .any(|(_, id, available)| id == "first" && *available),
        "the good program's rows are written: {catalog:?}"
    );
}

/// Rubbish output is the same per-program fault as a bad exit.
#[test]
fn setup_sync_rubbish_output_is_failed_row() {
    let h = Harness::new();
    write_two_runtime_registry(&h, SETUP_GOOD_ONE, "echo 'NOT JSON{{{{'");
    let summary = sync_setup_with_options(
        "human:tester",
        h.state.as_ref(),
        &h.registry,
        &h.executor(ChildEnvironment::new()),
        true,
        Duration::from_secs(10),
    )
    .unwrap();
    assert!(summary.applied, "{:?}", summary.error);
    assert_eq!(
        runtime_row(&summary, "beta.two").reason.as_deref(),
        Some("parse_failed")
    );
    assert!(
        catalog_cli_ids(&h).iter().any(|(_, id, _)| id == "first"),
        "the good program's rows are written"
    );
}

/// A program that hangs to its limit is that program's failed row.
#[test]
fn setup_sync_hang_is_failed_row() {
    let h = Harness::new();
    write_two_runtime_registry(&h, SETUP_GOOD_ONE, "exec /bin/sleep 30");
    let summary = sync_setup_with_options(
        "human:tester",
        h.state.as_ref(),
        &h.registry,
        &h.executor(ChildEnvironment::new()),
        true,
        Duration::from_millis(300),
    )
    .unwrap();
    assert!(summary.applied, "{:?}", summary.error);
    let two = runtime_row(&summary, "beta.two");
    assert_eq!(two.status, "failed");
    assert_eq!(two.reason.as_deref(), Some("exec_timeout"));
    assert!(
        catalog_cli_ids(&h).iter().any(|(_, id, _)| id == "first"),
        "the good program's rows are written"
    );
}

/// The broken program keeps its last good rows: they stay listed
/// and available, untouched by the run that could not read it.
#[test]
fn setup_sync_broken_keeps_last_good_rows() {
    let h = Harness::new();
    write_two_runtime_registry(&h, SETUP_GOOD_ONE, SETUP_GOOD_TWO);
    let executor = h.executor(ChildEnvironment::new());
    let first = sync_setup_with_options(
        "human:tester",
        h.state.as_ref(),
        &h.registry,
        &executor,
        true,
        Duration::from_secs(10),
    )
    .unwrap();
    assert!(first.applied);
    assert_eq!(first.error, None);
    write_two_runtime_registry(&h, SETUP_GOOD_ONE, "echo boom >&2\nexit 3");
    let second = sync_setup_with_options(
        "human:tester",
        h.state.as_ref(),
        &h.registry,
        &executor,
        true,
        Duration::from_secs(10),
    )
    .unwrap();
    assert!(second.applied, "{:?}", second.error);
    let catalog = catalog_cli_ids(&h);
    for id in ["first", "second"] {
        assert!(
            catalog
                .iter()
                .any(|(_, seen, available)| seen == id && *available),
            "last good rows stay listed and available: {catalog:?}"
        );
    }
}

/// Every program broken: the sync still answers (no rows to
/// write), and the catalog keeps whatever it had.
#[test]
fn setup_sync_all_broken_writes_nothing() {
    let h = Harness::new();
    write_two_runtime_registry(&h, "echo boom >&2\nexit 3", "echo 'NOT JSON{{{{'");
    let summary = sync_setup_with_options(
        "human:tester",
        h.state.as_ref(),
        &h.registry,
        &h.executor(ChildEnvironment::new()),
        true,
        Duration::from_secs(10),
    )
    .unwrap();
    assert!(!summary.applied);
    let error = summary.error.expect("every failure is told");
    assert!(error.contains("alpha.one"), "{error}");
    assert!(error.contains("beta.two"), "{error}");
    assert_no_row(&h);
}

#[test]
fn csd_real_port_spawn_confirmation_timeout() {
    let h = Harness::new();
    h.hold_script();
    let executor = h.executor(ChildEnvironment::new());
    let process = SlowSpawn {
        inner: executor.process.clone(),
        delay: Duration::from_millis(30),
    };
    let argv = Vec::new();
    let request = wefton_models::models_sync_exec::DiscoveryCaptureRequest {
        process: &process,
        parent_env: &executor.environment,
        exact_env: &executor.environment,
        command: h.script.to_str().unwrap(),
        argv: &argv,
        cwd: &h.root,
        timeout_ms: 500,
        spawn_timeout_ms: Some(10),
        max_output_bytes: 1024,
    };
    let outcome = executor.capture.capture(&request);
    let Some(error) = outcome.err() else {
        panic!("spawn should be uncertain");
    };
    assert_eq!(reason_of(&error), Some("spawn_uncertain"));
    assert_eq!(
        error.details.get("deadline"),
        Some(&JsonValue::String("spawn_confirmation".into()))
    );
}

struct TestObs;

impl CaptureObserver for TestObs {
    fn on_activity(&mut self) {}
    fn on_stderr(&mut self, _tail: &str) -> bool {
        false
    }
    fn on_event(&mut self, _event: &JsonValue) {}
    fn on_transport_event(&mut self, _mark: &TransportEventMark) {}
    fn is_final_result(&mut self, _stdout: &str) -> bool {
        false
    }
    fn on_result(&mut self) -> bool {
        false
    }
}

struct NeverCancel;

impl CancellationState for NeverCancel {
    fn is_cancelled(&self) -> bool {
        false
    }
    fn cancellation(&self) -> Option<CancellationRequest> {
        None
    }
}

struct AlreadyCancelled;

impl CancellationState for AlreadyCancelled {
    fn is_cancelled(&self) -> bool {
        true
    }
    fn cancellation(&self) -> Option<CancellationRequest> {
        None
    }
}

fn native_capture(
    command: &str,
    args: &[&str],
    cwd: &Path,
    timeout_ms: u64,
    spawn_timeout_ms: Option<u64>,
    max_output_bytes: Option<u64>,
) -> CaptureRequest {
    CaptureRequest {
        command: command.to_string(),
        argv: args.iter().map(|arg| arg.to_string()).collect(),
        cwd: cwd.to_path_buf(),
        env: ChildEnvironment::new(),
        exact_env: false,
        input: None,
        timeout_ms,
        spawn_timeout_ms,
        max_output_bytes,
        result_grace_ms: 0,
        stop_on_result: false,
        result_is_json: false,
        result_event: None,
        event_type_field: None,
        fallback_type_field: None,
    }
}

#[test]
fn csd_spawn_confirmation_deadline() {
    let native = wefton_process::tree_supervision::native_tree_supervisor(false);
    let process = SlowSpawn {
        inner: Arc::new(native),
        delay: Duration::from_millis(30),
    };
    let parent = ChildEnvironment::new();
    let mut obs = TestObs;

    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().to_str().unwrap().replace('\'', "'\\''");
    let script = format!(
        "n=0; while [ -d '{root}' ] && [ \"$n\" -lt 36000 ]; do /bin/sleep 0.1; n=$((n + 1)); done"
    );
    let req = native_capture(
        "/bin/sh",
        &["-c", &script],
        fixture.path(),
        500,
        Some(10),
        None,
    );
    let outcome = run_captured(&process, &parent, &req, &NeverCancel, &mut obs);
    let Some(error) = outcome.err() else {
        panic!("spawn should be uncertain");
    };
    assert_eq!(reason_of(&error), Some("spawn_uncertain"));
    assert_eq!(
        error.details.get("deadline"),
        Some(&JsonValue::String("spawn_confirmation".into()))
    );
}

#[test]
fn t12_captured_child_already_cancelled_no_spawn() {
    let temp = tempfile::tempdir().unwrap();
    let marker = temp.path().join("spawned");
    let process = wefton_process::tree_supervision::native_tree_supervisor(false);
    let parent = ChildEnvironment::new();
    let mut obs = TestObs;

    let script = format!("touch '{}'", marker.display());
    let req = native_capture(
        "/bin/sh",
        &["-c", script.as_str()],
        temp.path(),
        30_000,
        None,
        None,
    );
    let result = run_captured(&process, &parent, &req, &AlreadyCancelled, &mut obs)
        .expect("cancelled capture settles");
    assert_eq!(result.outcome, CaptureOutcome::Cancelled);
    assert_eq!(result.stdout, String::new());
    assert!(!marker.exists(), "already-cancelled capture must not spawn");
}

#[test]
fn csd_invalid_input_no_spawn() {
    let temp = tempfile::tempdir().unwrap();
    let marker = temp.path().join("spawned");
    let process = wefton_process::tree_supervision::native_tree_supervisor(false);
    let parent = ChildEnvironment::new();
    let mut obs = TestObs;
    let script = format!("touch '{}'", marker.display());
    let zero = native_capture(
        "/bin/sh",
        &["-c", script.as_str()],
        temp.path(),
        0,
        None,
        None,
    );
    let error = run_captured(&process, &parent, &zero, &NeverCancel, &mut obs)
        .expect_err("zero timeout is invalid");
    assert_eq!(error.message, "timeout_ms must be a positive number");
    let empty = native_capture("/bin/sh", &["-c", "exit 0"], temp.path(), 5_000, None, None);
    let empty = CaptureRequest {
        command: String::new(),
        ..empty
    };
    let error = run_captured(&process, &parent, &empty, &NeverCancel, &mut obs)
        .expect_err("empty command is invalid");
    assert_eq!(error.message, "command must be a non-empty string");
    assert!(!marker.exists(), "invalid input must not spawn");
}

#[test]
fn csd_native_spawn_refused_is_spawn_error() {
    let process = wefton_process::tree_supervision::native_tree_supervisor(false);
    let parent = ChildEnvironment::new();
    let mut obs = TestObs;

    let targets = [
        "/nonexistent-csd-binary".to_string(),
        std::env::temp_dir().to_string_lossy().into_owned(),
    ];
    for command in &targets {
        let req = native_capture(command, &[], &std::env::temp_dir(), 5_000, None, None);
        let result = run_captured(&process, &parent, &req, &NeverCancel, &mut obs)
            .expect("refused spawn settles");
        assert_eq!(result.outcome, CaptureOutcome::SpawnError);
        assert_eq!(result.exit_code, None);
        assert!(result.stdout.is_empty(), "refused spawn keeps no stdout");
    }
}

#[test]
fn t12_captured_child_output_over_cap() {
    let process = wefton_process::tree_supervision::native_tree_supervisor(false);
    let parent = ChildEnvironment::new();
    let mut obs = TestObs;

    let req = native_capture(
        "/bin/sh",
        &["-c", "yes x | head -c 100000"],
        &std::env::temp_dir(),
        10_000,
        None,
        Some(65_536),
    );
    let result = run_captured(&process, &parent, &req, &NeverCancel, &mut obs)
        .expect("over-cap capture settles");
    assert_eq!(result.outcome, CaptureOutcome::OutputLimit);
    assert_eq!(result.stdout.len(), 65_536);
}

const ASTRA: &str = "gpt-6.3-astra";
const EFFORTS: [&str; 7] = [
    "low",
    "medium",
    "high",
    "xhigh",
    "max",
    "ultra",
    "persistent",
];

impl Harness {
    // Keep the installed program's database and audit files off the disk
    // queue. Only the model discovery scripts need an executable volume.
    fn installed_fixture(bin: &Path) -> Self {
        let mut h = Self::in_dir(crate::disk_scratch::data_dir());
        h.script = bin.join("discover");
        h
    }

    fn codex_path(&self, version: &str) -> PathBuf {
        self.script.with_file_name(format!("codex-{version}"))
    }

    fn installed(&self, args: &[&str]) -> std::process::Output {
        let home = tempfile::tempdir().unwrap();
        crate::harness::ext::wefton_command()
            .env_clear()
            .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
            .env("HOME", home.path())
            .env("PATH", "/usr/bin:/bin")
            .env("WEFTON_RUNTIME_LIST_URL", "offline:fixture")
            .current_dir(home.path())
            .args(args)
            .args(["--actor", "human:probe", "--data-dir"])
            .arg(&self.root)
            .output()
            .unwrap()
    }

    fn models_part(&self, flags: &[&str], ok: bool) -> serde_json::Value {
        let mut args = vec!["maintenance", "--only", "models", "--json"];
        args.extend(flags);
        let output = self.installed(&args);
        assert_eq!(output.status.success(), ok, "{output:?}");
        let lines: Vec<serde_json::Value> = serde_json::Deserializer::from_slice(&output.stdout)
            .into_iter()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert_eq!(lines[0]["part"], "models");
        assert_eq!(lines[0]["ok"], ok, "{lines:?}");
        assert_eq!(
            lines[1]["parts"],
            serde_json::json!([{"ok":ok,"part":"models"}])
        );
        assert!(!String::from_utf8_lossy(&output.stderr).contains("RAW_MARKER"));
        assert!(!lines[0].to_string().contains("RAW_MARKER"));
        lines[0].clone()
    }

    fn write_codex_bundle(&self, version: &str, slugs: &[&str]) {
        use serde_json::json;
        let mut models: Vec<_> = slugs.iter().map(|slug| {
            let count = match *slug {
                ASTRA => 7,
                "gpt-5.5" => 4,
                "gpt-6-luna" | "gpt-5.6-luna" => 5,
                _ => 6,
            };
            let efforts = &EFFORTS[..count];
            json!({"slug":slug, "visibility":"list","display_name":slug.to_uppercase(),
                "supported_reasoning_levels": efforts.iter().map(|e| json!({"effort":e})).collect::<Vec<_>>()})
        }).collect();
        models.push(json!({"slug":"fixture-hidden","visibility":"hide"}));
        let path = self.codex_path(version);
        let script = format!(
            r#"#!/bin/sh
if [ "$*" != "debug models" ]; then
    touch "$0.unexpected"
    exit 1
fi
printf '%s' '{}'
"#,
            json!({"models":models})
        );
        wefton_testkit::exec_fixture::write_executable(&path, script.as_bytes(), 0o755).unwrap();
    }

    fn ready_codex(&self, version: &str) {
        use wefton_plugin_rules::manifest::{ManifestFormat, parse_manifest_text};
        use wefton_plugins::registry::n01_runtime_ready::{ReadyRuntime, mark_ready};
        let shipped: serde_json::Value =
            serde_json::from_str(include_str!("../../../../assets/runtimes/registry.json"))
                .unwrap();
        let entry = shipped["runtimes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["metadata"]["id"] == "openai.codex")
            .unwrap();
        let manifest = parse_manifest_text(&entry.to_string(), ManifestFormat::Json).unwrap();
        let path = self.codex_path(version);
        let digest = wefton_foundation::sha256_hex::sha256_hex(&std::fs::read(&path).unwrap());
        mark_ready(
            self.state.filesystem(),
            &ReadyRuntime {
                id: "openai.codex",
                plugin_version: version,
                binary_path: path.to_str().unwrap(),
                digest: &digest,
                manifest: &manifest,
                actor: "human:probe",
                tested_at: std::time::SystemTime::now(),
                data_dir_identity: self.root.to_str().unwrap(),
                schema_hash: None,
                source_path: None,
                outside_sandbox: true,
            },
        )
        .unwrap();
    }

    fn open_scratch(&self, repo: &Path) -> String {
        use wefton_service::orch_service as service;
        let git = |args: &[&str]| {
            assert!(
                wefton_testkit::git::command()
                    .env_clear()
                    .env("HOME", repo)
                    .current_dir(repo)
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            );
        };
        git(&["init", "-q"]);
        git(&[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "--allow-empty",
            "-qm",
            "base",
        ]);
        let sandbox = self.root.join("sandbox");
        std::fs::create_dir_all(&sandbox).unwrap();
        std::fs::write(self.root.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
        std::fs::write(
            sandbox.join("authority.json"),
            r#"{"backend":"bwrap","binary":"/usr/bin/bwrap"}"#,
        )
        .unwrap();
        std::fs::write(
            sandbox.join("approved-roots.json"),
            serde_json::json!({"write":[repo,self.root.join("worktrees")],"read_only":[]})
                .to_string(),
        )
        .unwrap();
        std::fs::write(sandbox.join("git-metadata.json"), r#"{"git":false}"#).unwrap();
        let svc = service::new_service(
            self.state.clone(),
            Arc::new(wefton_host_state::core_synced_folders::SyncedFolderGuard),
            service::ServiceOptions {
                data_dir: self.root.clone(),
                verify_root: None,
                verify_sandbox: None,
                lock_stale_ms: service::default_lock_stale_ms(),
                lock_timeout_ms: service::default_lock_timeout_ms(),
                lock_heartbeat_ms: service::default_lock_heartbeat_ms(),
            },
            Arc::new(wefton_process::tree_supervision::native_tree_supervisor(
                false,
            )),
            Arc::new(wefton_process::clock::NativeClock),
        )
        .unwrap();
        service::activate_effect_authorization(&svc, "human:probe", Some("bubblewrap")).unwrap();
        let open = self.installed(&[
            "project",
            "open",
            "--repo",
            repo.to_str().unwrap(),
            "--name",
            "scratch",
        ]);
        assert!(open.status.success(), "{open:?}");
        let project: serde_json::Value = serde_json::from_slice(&open.stdout).unwrap();
        project["id"].as_str().unwrap().to_owned()
    }

    fn spawn_probe(
        &self,
        project: &str,
        role: &str,
        name: &str,
        model: &str,
    ) -> std::process::Output {
        self.installed(&[
            "agent",
            "spawn",
            "--project",
            project,
            "--name",
            name,
            "--task-title",
            "Catalog selection",
            "--role",
            role,
            "--runtime",
            "openai.codex",
            "--model",
            model,
            "--effort",
            "high",
        ])
    }
}

#[test]
fn installed_codex_catalog_follows_ready_entry() {
    let bin = tempfile::tempdir().unwrap();
    let h = Harness::installed_fixture(bin.path());
    let mut slugs = vec![
        "gpt-6-astra",
        "gpt-6.1-sol",
        "gpt-6-sol",
        "gpt-6-luna",
        "gpt-5.6-sol",
        "gpt-5.6-terra",
        "gpt-5.6-luna",
        "gpt-5.5",
    ];
    h.write_codex_bundle("0.163.0", &slugs);
    slugs.extend([ASTRA, "gpt-6.2-sol", "gpt-6.2-astra", "gpt-6.1-terra"]);
    h.write_codex_bundle("0.178.0", &slugs);
    h.ready_codex("0.163.0");
    let first = h.models_part(&["--apply-models"], true);
    assert_eq!(first["added"], 8);
    assert!(!first.to_string().contains(ASTRA));
    // The isolated Git copy needs a source outside the private /dev mount.
    let repo = tempfile::tempdir().unwrap();
    let project = h.open_scratch(repo.path());
    // Byte-exact audit assertions need a quiet runner: opt out of auto-start.
    let quiet = h.installed(&[
        "project",
        "limits",
        "set",
        "runner.auto_start=false",
        "--project",
        &project,
    ]);
    assert!(quiet.status.success(), "{quiet:?}");
    let lead = h.spawn_probe(&project, "leader", "lead", "gpt-5.5");
    assert!(lead.status.success(), "{lead:?}");
    let rejected = h.spawn_probe(&project, "worker", "astra-probe", ASTRA);
    assert!(!rejected.status.success());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("model_not_in_catalog"));
    h.ready_codex("0.178.0");
    let before = h.policy_row().unwrap();
    let audit = std::fs::read(h.root.join("audit.log")).unwrap();
    let database = std::fs::read(h.root.join("wefton.db")).unwrap();
    for flag in ["--dry-run", "--no-apply-models"] {
        let preview = h.models_part(&[flag], true);
        assert_eq!(preview["applied"], false);
        assert_eq!(preview["added"], 4);
        // The eight existing names acquire the new binary stamp.
        assert_eq!(preview["unchanged"], 0);
        assert_eq!(preview["updated"], 8);
        assert_eq!(preview["revision"], before.version);
        let changes = preview["pending"].as_array().unwrap();
        assert_eq!(changes.len(), 12);
        let astra = changes.iter().find(|row| row["cli_id"] == ASTRA).unwrap();
        assert_eq!(astra["model"], "gpt 6.3 astra");
        assert_eq!(astra["runtime"], "codex");
        assert_eq!(astra["efforts"], serde_json::json!(EFFORTS));
        assert_eq!(h.policy_row().unwrap(), before);
        if flag == "--dry-run" {
            assert_eq!(std::fs::read(h.root.join("audit.log")).unwrap(), audit);
            assert_eq!(std::fs::read(h.root.join("wefton.db")).unwrap(), database);
        } else {
            let events = sync_events(&h);
            assert_eq!(events.len(), 2);
            assert_eq!(field(&events[1].1, "apply"), Some(&JsonValue::Bool(false)));
        }
    }
    let applied = h.models_part(&["--apply-models"], true);
    assert_eq!(applied["applied"], true);
    assert_eq!(applied["added"], 4);
    assert_eq!(applied["updated"], 8);
    let again = h.models_part(&[], true);
    assert_eq!(again["added"], 0);
    assert_eq!(again["unchanged"], 12);
    assert_eq!(applied["catalog"], again["catalog"]);
    let policy = wefton_model_rules::model_policy::decode_model_policy(&JsonValue::Object(
        h.policy_row().unwrap().fields,
    ))
    .unwrap();
    assert_eq!(policy.catalog.len(), 12);
    for slug in slugs {
        assert_eq!(
            policy
                .catalog
                .iter()
                .filter(|row| row.cli_id.as_deref() == Some(slug))
                .count(),
            1
        );
    }
    let row = policy
        .catalog
        .iter()
        .find(|row| row.cli_id.as_deref() == Some(ASTRA))
        .unwrap();
    assert_eq!(row.model, "gpt 6.3 astra");
    assert_eq!(row.efforts, EFFORTS);
    let worker = h.spawn_probe(&project, "worker", "astra-probe", ASTRA);
    assert!(worker.status.success(), "{worker:?}");
    let started: serde_json::Value = serde_json::from_slice(&worker.stdout).unwrap();
    assert_eq!(started["model"], ASTRA);
    assert_eq!(started["effort"], "high");
    let agent = h
        .state
        .project_store(&project)
        .unwrap()
        .get("agents", started["agentId"].as_str().unwrap())
        .unwrap()
        .unwrap();
    // The store keeps the program's own id, not the display label.
    assert_eq!(agent.fields["modelId"], JsonValue::String(ASTRA.into()));
    // The spawn-time choice record finds the catalog row under that id too.
    let JsonValue::Object(record) = &agent.fields["choiceRecord"] else {
        panic!("missing choice record")
    };
    assert_eq!(record["cliId"], JsonValue::String(ASTRA.into()));
    let JsonValue::String(worktree) = &agent.fields["worktree"] else {
        panic!("missing worktree")
    };
    assert!(Path::new(worktree).join(".git").exists());
    let rejected = h.spawn_probe(
        &project,
        "worker",
        "astra-probe",
        "nonexistent-fixture-model",
    );
    assert!(!rejected.status.success());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("model_not_in_catalog"));
    for version in ["0.163.0", "0.178.0"] {
        assert!(
            !bin.path()
                .join(format!("codex-{version}.unexpected"))
                .exists()
        );
    }
}

#[test]
fn installed_codex_failures_keep_last_good_policy() {
    let bin = tempfile::tempdir().unwrap();
    let h = Harness::installed_fixture(bin.path());
    let registry = h.root.join("runtimes/registry.json");
    h.write_codex_bundle("0.163.0", &["fixture-keep"]);
    h.ready_codex("0.163.0");
    let good: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&registry).unwrap()).unwrap();
    h.models_part(&["--apply-models"], true);
    let before = h.policy_row().unwrap();
    let mut no_spec = good.clone();
    no_spec["runtimes"][0]["spec"]["model"] = serde_json::json!({});
    let mut unready = good.clone();
    unready["runtimes"][0]["state"] = serde_json::json!("INSTALLED");
    for (entry, reason) in [
        (no_spec, "model_discovery_unavailable"),
        (unready, "runtime_not_ready"),
    ] {
        std::fs::write(&registry, entry.to_string()).unwrap();
        for flag in ["--dry-run", "--apply-models"] {
            let part = h.models_part(&[flag], false);
            assert_eq!(part["reason"], reason);
            assert_eq!(h.policy_row().unwrap(), before);
        }
    }
    for (body, reason) in [
        ("echo RAW_MARKER >&2; exit 7", "exec_failed"),
        ("echo RAW_MARKER", "parse_failed"),
        (r#"echo '{"models":[]}'"#, "parse_failed"),
    ] {
        h.write_registry("READY");
        h.write_script(body);
        for flag in ["--dry-run", "--no-apply-models", "--apply-models"] {
            let part = h.models_part(&[flag], false);
            assert_eq!(part["reason"], reason);
            assert_eq!(h.policy_row().unwrap(), before);
        }
    }
    // Replace the inventory during capture. The obsolete result must not commit.
    std::fs::write(h.root.join("replacement"), good.to_string()).unwrap();
    let root = h.root.to_str().unwrap().replace('\'', "'\\''");
    h.write_script(&format!(
        r#"mv '{root}/replacement' '{root}/runtimes/registry.json'
echo '{{"models":[{{"slug":"stale-model"}}]}}'"#
    ));
    let part = h.models_part(&["--apply-models"], false);
    assert_eq!(part["reason"], "runtime_inventory_changed");
    assert_eq!(h.policy_row().unwrap(), before);
}

#[test]
fn installed_codex_effort_update_preserves_manual_policy_and_other_runtime() {
    use wefton_plugin_rules::manifest::{ManifestFormat, parse_manifest_text};
    let h = Harness::new();
    std::fs::create_dir_all(h.root.join("locks")).unwrap();
    let policy = serde_json::json!({
        "revision":1,
        "catalog":[
            {"cli":"other","model":"fixture keep","cliId":"other-only","efforts":["low"]},
            {"cli":"codex","model":"fixture keep","cliId":"old-id","efforts":["high"],
             "tier_provenance":{"value":"high","source_kind":"human","source_ref":"audit-a",
                 "date":"2026-01-01T00:00:00.000Z","verified":true},
             "tier_override":{"tier":"high","actor":"human:probe","changed_at":"2026-01-01T00:00:00.000Z",
                 "reason":"test","policy_revision":1,"event_id":"event-a"}}
        ],
        "assignments":{"leader":null,"codex":{"leader":null,"reviewer":null,"worker":{"model":"fixture keep","effort":"high"}}},
        "agentOverrides":{"agent-a":{"model":"fixture keep","effort":"high"}}
    });
    let JsonValue::Object(fields) =
        parse_manifest_text(&policy.to_string(), ManifestFormat::Json).unwrap()
    else {
        unreachable!()
    };
    h.state
        .store()
        .insert(
            "model-policy",
            &wefton_state_ports::store::InsertRecord {
                id: "policy".into(),
                fields,
            },
        )
        .unwrap();
    let before = h.policy_row().unwrap();
    h.write_codex_bundle("0.178.0", &["fixture-keep"]);
    h.ready_codex("0.178.0");
    let preview = h.models_part(&["--dry-run"], true);
    // The id changed (with new levels): the old id makes no second
    // row, the row itself moves to the new id, and nothing is recorded
    // beside the list: a seat on the old id is refused with the list.
    assert_eq!(preview["added"], 0);
    assert_eq!(preview["updated"], 1);
    assert_eq!(preview["pending"].as_array().unwrap().len(), 1);
    assert_eq!(preview["pending"][0]["change"], "updated");
    assert_eq!(preview["pending"][0]["model"], "fixture keep");
    assert_eq!(preview["pending"][0]["cli_id"], "fixture-keep");
    assert_eq!(h.policy_row().unwrap(), before);
    let applied = h.models_part(&["--apply-models"], true);
    assert_eq!(applied["added"], 0);
    assert_eq!(applied["updated"], 1);
    let mut expected = policy;
    expected["catalog"][1]["cliId"] = serde_json::json!("fixture-keep");
    expected["catalog"][1]["efforts"] = serde_json::json!(&EFFORTS[..6]);
    expected["revision"] = serde_json::json!(2);
    let stored: serde_json::Value =
        serde_json::from_str(&wefton_storage::st_audit_log::canonical_json(
            &JsonValue::Object(h.policy_row().unwrap().fields),
        ))
        .unwrap();
    // No second row with the old id anywhere in the list.
    let catalog = stored["catalog"].as_array().unwrap();
    assert_eq!(catalog.len(), 2);
    for row in catalog {
        assert_ne!(row["cliId"], serde_json::json!("old-id"), "{row}");
    }
    // Nothing is recorded beside the list for the changed id.
    assert!(
        stored.get("renames").is_none(),
        "no move records beside the list: {stored}"
    );
    let digest = wefton_plugins::registry::n01_registry_file::inventory(h.state.filesystem())
        .unwrap()
        .remove(0)
        .digest;
    expected["catalog"][1]["binary_hash"] = serde_json::json!(digest);
    let at = stored["catalog"][1]["probed_at"].as_u64().unwrap();
    assert!(at > 0);
    expected["catalog"][1]["probed_at"] = serde_json::json!(at);
    assert_eq!(stored, expected);
}

struct StaticSessionProbe {
    hash: String,
    fail: std::sync::atomic::AtomicBool,
    probes: std::sync::atomic::AtomicUsize,
}

impl StaticSessionProbe {
    fn with_hash(hash: &str) -> Self {
        Self {
            hash: hash.to_owned(),
            fail: std::sync::atomic::AtomicBool::new(false),
            probes: std::sync::atomic::AtomicUsize::new(0),
        }
    }
    fn probe_count(&self) -> usize {
        self.probes.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl AcpSessionProbe for StaticSessionProbe {
    fn probe(&self, runtime_id: &str) -> wefton_models::models_sync_exec::AcpProbeResult {
        use wefton_models::models_sync_exec::AcpProbeResult;
        if runtime_id != "github.copilot" {
            return AcpProbeResult::NotHandled;
        }
        if self.fail.load(std::sync::atomic::Ordering::SeqCst) {
            return AcpProbeResult::Failed {
                reason: "probe_failed".into(),
                detail: "stand-in failure".into(),
            };
        }
        self.probes
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        AcpProbeResult::Probed(vec![DiscoveredEntry {
            cli: "copilot".into(),
            model: "m-live".into(),
            efforts: vec!["low".into(), "high".into()],
            cli_id: "m-live".into(),
            free: None,
            raw_observations: Vec::new(),
            probed_binary_hash: Some(self.hash.clone()),
            probed_sign_in: None,
            levels_source: None,
        }])
    }
    fn current_binary_hash(&self, runtime_id: &str) -> Option<String> {
        (runtime_id == "github.copilot").then(|| self.hash.clone())
    }
}

#[test]
fn acp_session_probe_feeds_sync_without_a_cli_command() {
    // Grok and Copilot lists come from session/new, not from a CLI
    // discovery command; sync stores the probed rows with their age.
    let h = Harness::new();
    let registry = serde_json::json!({"version": 1, "runtimes": [
        {"id": "github.copilot", "state": "READY", "path": h.script, "spec": {"model": {}}},
    ]});
    std::fs::write(h.root.join("runtimes/registry.json"), registry.to_string()).unwrap();
    let mut executor = h.executor(ChildEnvironment::new());
    executor.acp_session = Some(Arc::new(StaticSessionProbe::with_hash("hash-1")));
    let result = sync("human:tester", h.state.as_ref(), &h.registry, &executor).unwrap();
    assert!(result.applied, "{:?}", result.error);
    let policy = wefton_model_rules::model_policy::decode_model_policy(&JsonValue::Object(
        h.policy_row().unwrap().fields,
    ))
    .unwrap();
    let row = policy
        .catalog
        .iter()
        .find(|row| row.cli == "copilot" && row.model == "m-live")
        .expect("session/new row is stored");
    assert_eq!(row.efforts, ["low", "high"]);
}

fn reviewed_harness() -> (Harness, Arc<StaticSessionProbe>) {
    let h = Harness::new();
    let registry = serde_json::json!({"version": 1, "runtimes": [
        {"id": "github.copilot", "state": "READY", "path": h.script, "spec": {"model": {}}},
    ]});
    std::fs::write(h.root.join("runtimes/registry.json"), registry.to_string()).unwrap();
    let probe = Arc::new(StaticSessionProbe::with_hash("hash-1"));
    let mut executor = h.executor(ChildEnvironment::new());
    executor.acp_session = Some(probe.clone());
    let result = sync("human:tester", h.state.as_ref(), &h.registry, &executor).unwrap();
    assert!(result.applied, "{:?}", result.error);
    assert_eq!(probe.probe_count(), 1);
    (h, probe)
}

fn live_row(h: &Harness) -> wefton_model_rules::model_policy::CatalogEntry {
    let policy = wefton_model_rules::model_policy::decode_model_policy(&JsonValue::Object(
        h.policy_row().unwrap().fields,
    ))
    .unwrap();
    policy
        .catalog
        .iter()
        .find(|row| row.cli == "copilot" && row.model == "m-live")
        .expect("session/new row is stored")
        .clone()
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|age| age.as_secs())
        .unwrap_or(0)
}

#[test]
fn sync_stamps_session_rows_and_skips_young_lists() {
    // The probed row carries when it was read and which
    // binary answered; a second sync the same day asks nothing and
    // keeps the stamps.
    let (h, probe) = reviewed_harness();
    let row = live_row(&h);
    let stamp = row.probed_at.expect("sync stamps the read time");
    assert!(now_unix() - stamp < 60, "{stamp}");
    assert_eq!(row.probed_binary_hash.as_deref(), Some("hash-1"));
    let mut executor = h.executor(ChildEnvironment::new());
    executor.acp_session = Some(probe.clone());
    // LIVE-GROK 12-25 G-6: the second sync ran (nothing to ask); it
    // must not report "no READY runtime plugin could be run".
    let again = sync("human:tester", h.state.as_ref(), &h.registry, &executor).unwrap();
    assert!(again.applied, "{:?}", again.error);
    assert_eq!(again.error, None);
    assert_eq!(probe.probe_count(), 1, "the young list is not asked again");
    assert_eq!(live_row(&h).probed_at, Some(stamp), "stamps are kept");
}

#[test]
fn sync_reasks_lists_older_than_a_day() {
    // Older than 24 h: asked again at the next background sync, and
    // the new answer re-stamps the row.
    let (h, probe) = reviewed_harness();
    let old = now_unix() - 25 * 3600;
    let version = h.policy_row().unwrap().version;
    h.state
        .store()
        .update("model-policy", "policy", Some(version), &mut |row| {
            let Some(JsonValue::Array(rows)) = row.fields.get_mut("catalog") else {
                panic!("catalog rows");
            };
            for row in rows.iter_mut() {
                let JsonValue::Object(row) = row else {
                    continue;
                };
                row.insert(
                    "probed_at".into(),
                    JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(old)),
                );
            }
            Ok(None)
        })
        .unwrap();
    let mut executor = h.executor(ChildEnvironment::new());
    executor.acp_session = Some(probe.clone());
    let result = sync("human:tester", h.state.as_ref(), &h.registry, &executor).unwrap();
    assert!(result.applied, "{:?}", result.error);
    assert_eq!(probe.probe_count(), 2, "the old list is asked again");
    let stamp = live_row(&h).probed_at.unwrap();
    assert!(now_unix() - stamp < 60, "{stamp}");
}

#[test]
fn sync_reasks_lists_from_another_binary() {
    // Same day, another binary hash: asked again, and the row takes
    // the new hash.
    let (h, _) = reviewed_harness();
    let probe = Arc::new(StaticSessionProbe::with_hash("hash-2"));
    let mut executor = h.executor(ChildEnvironment::new());
    executor.acp_session = Some(probe.clone());
    let result = sync("human:tester", h.state.as_ref(), &h.registry, &executor).unwrap();
    assert!(result.applied, "{:?}", result.error);
    assert_eq!(probe.probe_count(), 1);
    assert_eq!(live_row(&h).probed_binary_hash.as_deref(), Some("hash-2"));
}

#[test]
fn failed_look_keeps_the_old_list() {
    // The probe fails: sync keeps the stored rows with their stamps,
    // and `models list` says how old they are.
    let (h, probe) = reviewed_harness();
    let before = live_row(&h);
    probe.fail.store(true, std::sync::atomic::Ordering::SeqCst);
    let mut executor = h.executor(ChildEnvironment::new());
    executor.acp_session = Some(probe.clone());
    let _ = sync("human:tester", h.state.as_ref(), &h.registry, &executor).unwrap();
    // The freshness gate still sees a young, same-hash list, so no
    // probe runs; force the question by ageing the row instead.
    let old = now_unix() - 25 * 3600;
    let version = h.policy_row().unwrap().version;
    h.state
        .store()
        .update("model-policy", "policy", Some(version), &mut |row| {
            let Some(JsonValue::Array(rows)) = row.fields.get_mut("catalog") else {
                panic!("catalog rows");
            };
            for row in rows.iter_mut() {
                let JsonValue::Object(row) = row else {
                    continue;
                };
                row.insert(
                    "probed_at".into(),
                    JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(old)),
                );
            }
            Ok(None)
        })
        .unwrap();
    let _ = sync("human:tester", h.state.as_ref(), &h.registry, &executor).unwrap();
    let after = live_row(&h);
    assert_eq!(after.model, before.model);
    assert_eq!(after.efforts, before.efforts);
    assert_eq!(after.probed_at, Some(old), "the old stamp stays");
}

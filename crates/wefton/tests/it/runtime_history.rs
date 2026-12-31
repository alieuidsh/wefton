#![cfg(all(target_os = "linux", feature = "test-runtime"))]

use super::acp_g15_e2e_fake_acceptance::{
    SEAT_LEADER, close, compose, seat_leader, seed_project_state,
};
use serde_json::Value;
use std::{fs, path::PathBuf, time::Duration};
use wefton_foundation::core_error::JsonValue;

const PROJECT: &str = "project_11111111111111111111111111111111";
const RUNTIME: &str = "unverified.demo";
const TURN_SECONDS: u64 = 120;

struct Fixture {
    dir: tempfile::TempDir,
    data: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let repo = dir.path().join("repo");
        for path in [&data, &repo, &dir.path().join("home/.demo")] {
            fs::create_dir_all(path).unwrap();
        }
        if let Some(copy) = std::env::var_os("WEFTON_TEST_FIXTURE_DB") {
            fs::copy(copy, data.join("wefton.db")).unwrap();
        }
        fs::write(
            data.join("sandbox.json"),
            r#"{"runtime":"bubblewrap","executable":"/usr/bin/bwrap"}"#,
        )
        .unwrap();
        seed_project_state(&data, &repo, TURN_SECONDS * 1000);
        let binary = dir.path().join("wefton-fake-acp");
        fs::copy(env!("CARGO_BIN_EXE_wefton-fake-acp"), &binary).unwrap();
        fs::write(dir.path().join("demo.bundle"), b"bundle").unwrap();
        let path = dir.path().join("manifest.json");
        let mut manifest: Value =
            serde_json::from_str(include_str!("fixtures/acp_demo.json")).unwrap();
        manifest["launch"]["args"] = serde_json::json!(["--trace-methods", "ok"]);
        fs::write(&path, manifest.to_string()).unwrap();
        let digest = wefton_foundation::sha256_hex::sha256_hex(&fs::read(&binary).unwrap());
        let fixture = Self { dir, data };
        fixture.run(&[
            "runtime",
            "community",
            "add",
            "--manifest",
            path.to_str().unwrap(),
            "--runtime-binary",
            binary.to_str().unwrap(),
            "--pin-sha256",
            &digest,
            "--accept-unverified",
        ]);
        fixture
    }

    fn run(&self, args: &[&str]) -> Value {
        let cli = std::env::var_os("WEFTON_TEST_INSTALLED_BIN")
            .unwrap_or_else(|| env!("CARGO_BIN_EXE_wefton").into());
        let mut command = wefton_testkit::command_from(cli);
        command.env_clear();
        command
            .env("HOME", self.dir.path().join("home"))
            .env("PATH", "/usr/bin:/bin")
            .current_dir(self.dir.path())
            .args(args)
            .args(["--json", "--data-dir"])
            .arg(&self.data)
            .args(["--actor", "human:tester"]);
        wefton_testkit::test_lang::pin_child_lang_after_clear(&mut command);
        let output = super::harness::ext::run_command_timeout(
            &mut command,
            Duration::from_secs(TURN_SECONDS + 120),
        )
        .unwrap();
        assert!(output.status.success(), "{args:?} {output:?}");
        serde_json::from_slice(&output.stdout)
            .or_else(|_| {
                serde_json::from_slice(
                    output
                        .stdout
                        .trim_ascii_end()
                        .rsplit(|b| *b == b'\n')
                        .next()
                        .unwrap(),
                )
            })
            .unwrap()
    }

    fn leader(&self) -> String {
        // The leader is the person's own agent: it takes the seat with
        // `wefton leader acquire`, no runtime — a community runtime cannot
        // take the leader role on linux — then the worker spawns with --from.
        seat_leader(&self.data, PROJECT, RUNTIME);
        let acquired = self.run(&["leader", "acquire", "--project", PROJECT]);
        assert_eq!(acquired["leaderId"].as_str().unwrap(), SEAT_LEADER);
        SEAT_LEADER.to_owned()
    }

    fn worker(&self, leader: &str) -> Value {
        self.run(&[
            "agent",
            "spawn",
            "--project",
            PROJECT,
            "--name",
            "demo",
            "--role",
            "worker",
            "--runtime",
            RUNTIME,
            "--model",
            "m-b",
            "--effort",
            "high",
            "--task-title",
            "test",
            "--task-text",
            "Reply OK",
            "--from",
            leader,
            "--request-id",
            "demo-worker",
        ])
    }
}

fn assert_labels(first: &Value, later: &Value) {
    assert_eq!(first["runtime_tier"], "community");
    assert_eq!(first["runtime_admission"], "community");
    for key in [
        "runtime_tier",
        "runtime_admission",
        "warning_en",
        "warning_zh_tw",
    ] {
        assert!(!first[key].as_str().unwrap().is_empty());
        assert_eq!(later[key], first[key], "{key}");
    }
}

#[test]
fn real_iso_bound_spawn_replay_preserves_runtime_labels() {
    if !super::acp_g15_e2e_fake_acceptance::nested_bwrap_available() {
        return;
    }
    let fixture = Fixture::new();
    let leader = fixture.leader();
    let first = fixture.worker(&leader);
    let replay = fixture.worker(&leader);
    for key in ["requestId", "agentId", "taskId", "runId"] {
        assert!(first[key].is_string());
        assert_eq!(first[key], replay[key], "{key}");
    }
    assert_labels(&first, &replay);
}

#[test]
fn real_iso_task_uses_assignee_history_after_runtime_removal() {
    let fixture = Fixture::new();
    let leader = fixture.leader();
    let worker = fixture.worker(&leader);
    let agent = worker["agentId"].as_str().unwrap();
    fixture.run(&[
        "session",
        "run",
        "--once",
        "--write",
        "--project",
        PROJECT,
        "--agent",
        agent,
        "--run-id",
        worker["runId"].as_str().unwrap(),
    ]);
    let mut services = compose(&fixture.data);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    let attempts = store.list("host-run-records", &|r| {
        matches!(r.fields.get("agentId"),Some(JsonValue::String(id)) if id == agent)
            && matches!(r.fields.get("runtime_admission"),Some(JsonValue::String(a)) if a == "community")
    }).unwrap();
    assert!(!attempts.is_empty());
    assert!(store.get("agent-admissions", agent).unwrap().is_some());
    store.delete("agent-admissions", agent, None).unwrap();
    assert!(store.get("agent-admissions", agent).unwrap().is_none());
    // The runtime-less leader holds the lead by lease, not by admission.
    let status = fixture.run(&["leader", "status", "--project", PROJECT]);
    assert_eq!(status["holderAgentId"].as_str().unwrap(), leader);
    assert_eq!(status["state"].as_str().unwrap(), "live");
    close(&mut services);
    fixture.run(&["runtime", "community", "remove", "--runtime", RUNTIME]);
    let task = fixture.run(&["task", "show", worker["taskId"].as_str().unwrap()]);
    assert_labels(&worker, &task);
}

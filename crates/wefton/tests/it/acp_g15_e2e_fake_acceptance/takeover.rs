//! R6-JOIN takeover: a new program version retires the levels the
//! old one probed, while the seat on the old model still turns.
//!
//! The community demo runtime stands in for an ACP runtime: the
//! binary swap plus `community add` is a real takeover (the registry
//! digest moves for real), and the stamped catalog rows are the data
//! an ACP probe would have written (same stamp fields, same filter).
//! A fixture cannot re-probe like a signed-in ACP runtime, so the
//! fresh-levels half stays with the session-probe tests; this test
//! owns the retirement half plus the seat that keeps working.
#![cfg(target_os = "linux")]

use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use serde_json::Value;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::{InsertRecord, StatePorts, StorePort};

use super::deadlines;
use super::{SEAT_LEADER, digest_bytes, seat_leader};

const RUNTIME: &str = "unverified.demo";

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

struct Rig {
    _temp: tempfile::TempDir,
    dir: PathBuf,
    home: PathBuf,
    data: PathBuf,
    bin: PathBuf,
    cli: std::ffi::OsString,
}

impl Rig {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().to_owned();
        let home = dir.join("home");
        let data = dir.join("data");
        let repo = dir.join("repo");
        for path in [&data, &home, &repo, &home.join(".demo")] {
            fs::create_dir(path).unwrap();
        }
        fs::write(
            data.join("sandbox.json"),
            r#"{"runtime":"bubblewrap","executable":"/usr/bin/bwrap"}"#,
        )
        .unwrap();
        deadlines::setup(&data, &repo, "takeover");
        let bin = dir.join("demo");
        fs::copy(env!("CARGO_BIN_EXE_wefton-fake-acp"), &bin).unwrap();
        fs::write(dir.join("demo.bundle"), b"bundle").unwrap();
        let cli = std::env::var_os("WEFTON_TEST_INSTALLED_BIN")
            .unwrap_or_else(|| env!("CARGO_BIN_EXE_wefton").into());
        Self {
            _temp: temp,
            dir,
            home,
            data,
            bin,
            cli,
        }
    }

    fn call(&self, args: &[&str]) -> std::process::Output {
        let mut cmd = wefton_testkit::command_from(&self.cli);
        cmd.env_clear();
        cmd.env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0");
        cmd.env("HOME", &self.home)
            .env("PATH", "/usr/bin:/bin")
            .current_dir(&self.dir)
            .args(args)
            .args(["--json", "--data-dir"])
            .arg(&self.data);
        if args != ["status"] && !matches!(args.first(), Some(&"doctor" | &"models")) {
            cmd.args(["--actor", "human:tester"]);
        }
        wefton_testkit::test_lang::pin_child_lang_after_clear(&mut cmd);
        crate::harness::ext::run_command_timeout(&mut cmd, deadlines::outer(deadlines::REVIEWED_MS))
            .unwrap()
    }

    fn run(&self, args: &[&str]) -> Value {
        let out = self.call(args);
        assert!(out.status.success(), "{out:?}");
        serde_json::from_slice(
            out.stdout
                .trim_ascii_end()
                .rsplit(|byte| *byte == b'\n')
                .next()
                .unwrap(),
        )
        .unwrap()
    }

    fn add(&self) -> String {
        let mut manifest: Value = serde_json::from_str(super::DEMO).unwrap();
        manifest["launch"]["args"] = serde_json::json!(["--trace-methods", "takeover"]);
        fs::write(self.dir.join("manifest.json"), manifest.to_string()).unwrap();
        let hash = digest_bytes(&fs::read(&self.bin).unwrap());
        let out = self.call(&[
            "runtime",
            "community",
            "add",
            "--manifest",
            self.dir.join("manifest.json").to_str().unwrap(),
            "--runtime-binary",
            self.bin.to_str().unwrap(),
            "--pin-sha256",
            &hash,
            "--accept-unverified",
        ]);
        assert!(out.status.success(), "{out:?}");
        hash
    }

    fn registry_digest(&self) -> String {
        let registry: Value = serde_json::from_str(
            &fs::read_to_string(self.data.join("runtimes/registry.json")).unwrap(),
        )
        .unwrap();
        registry["runtimes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == RUNTIME)
            .unwrap()["digest"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn state(&self) -> impl StatePorts {
        use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
        use wefton_storage::st_store::{FileStoreOptions, open_file_store, storage_state_ports};
        storage_state_ports(
            open_file_store(FileStoreOptions {
                dir: self.data.clone(),
                lock_timeout: Duration::from_secs(5),
                max_cache_bytes: 0,
            }),
            open_audit_log(AuditLogOptions {
                file: self.data.join(wefton_foundation::AUDIT_LOG_FILE),
                lock_timeout: Duration::from_secs(5),
                max_segment_bytes: 5_000_000,
            }),
            Box::new(wefton_host_state::fs_boundary::host_filesystem_adapter(&self.data).unwrap()),
            Box::new(
                wefton_host_state::signin_store::host_credential_store(&self.data, vec![]).unwrap(),
            ),
        )
    }

    /// The rows an ACP probe of this binary would have stored: the
    /// model the demo advertises, stamped with the binary's hash.
    fn stamp_levels(&self, binary_hash: &str) {
        let row = JsonValue::Object(
            [
                ("model".into(), text("m-a")),
                ("cli".into(), text("demo")),
                ("cliId".into(), text("m-a")),
                (
                    "efforts".into(),
                    JsonValue::Array(vec![text("low"), text("medium"), text("high")]),
                ),
                ("binary_hash".into(), text(binary_hash)),
                (
                    "probed_at".into(),
                    JsonValue::Number(JsonNumber::Unsigned(
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap()
                            .as_secs(),
                    )),
                ),
            ]
            .into(),
        );
        self.state()
            .store()
            .insert(
                "model-policy",
                &InsertRecord {
                    id: "policy".into(),
                    fields: [
                        ("catalog".into(), JsonValue::Array(vec![row])),
                        (
                            "assignments".into(),
                            JsonValue::Object([("leader".into(), JsonValue::Null)].into()),
                        ),
                        (
                            "revision".into(),
                            JsonValue::Number(JsonNumber::Unsigned(1)),
                        ),
                    ]
                    .into(),
                },
            )
            .unwrap();
    }

    fn seat_model(&self, agent: &str) -> String {
        use wefton_storage::st_store::{FileStoreOptions, open_file_store};
        let store = open_file_store(FileStoreOptions {
            dir: self.data.join("projects").join(super::PROJECT),
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 0,
        });
        let seat = store.get("agents", agent).unwrap().unwrap();
        match seat.fields.get("modelId") {
            Some(JsonValue::String(model)) => model.clone(),
            other => panic!("seat {agent} has no modelId: {other:?}"),
        }
    }

    fn listed_models(&self) -> Vec<String> {
        // `models list` needs no actor; run() adds one anyway, which
        // the command accepts like the other readers.
        let listed = self.run(&["models", "list"]);
        listed["models"]
            .as_array()
            .map(|rows| {
                rows.iter()
                    .filter_map(|row| row["model"].as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// A taken version retires the old binary's levels from the list a
/// seat resolves through, while the seat itself finishes on its
/// stored model with the new binary serving.
#[test]
fn real_iso_takeover_retires_old_levels_and_the_seat_turns_on() {
    if !super::nested_bwrap_available() {
        return;
    }
    let rig = Rig::new();
    let first = rig.add();
    assert_eq!(rig.registry_digest(), first);
    rig.stamp_levels(&first);
    assert_eq!(rig.listed_models(), vec!["m-a".to_owned()]);

    // The seat: the leader takes its chair, then the worker spawns
    // with the advertised model and queues one turn.
    seat_leader(&rig.data, super::PROJECT, RUNTIME);
    let acquired = rig.run(&["leader", "acquire", "--project", super::PROJECT]);
    assert_eq!(acquired["leaderId"].as_str().unwrap(), SEAT_LEADER);
    let worker = rig.run(&[
        "agent",
        "spawn",
        "--project",
        super::PROJECT,
        "--name",
        "demo",
        "--role",
        "worker",
        "--runtime",
        RUNTIME,
        "--model",
        "m-a",
        "--effort",
        "high",
        "--task-title",
        "test",
        "--task-text",
        "Reply OK",
        "--from",
        SEAT_LEADER,
    ]);
    let agent = worker["agentId"].as_str().unwrap().to_owned();
    let turn = |agent: &str, run_id: &str| {
        rig.call(&[
            "session",
            "run",
            "--once",
            "--write",
            "--project",
            super::PROJECT,
            "--agent",
            agent,
            "--run-id",
            run_id,
        ])
    };
    let first_turn = turn(&agent, worker["runId"].as_str().unwrap());
    assert!(first_turn.status.success(), "{first_turn:?}");

    // The takeover: new bytes, re-admitted under a new pin. The old
    // binary's levels leave the list at once.
    let mut second = fs::read(&rig.bin).unwrap();
    second.extend_from_slice(b"r6-takeover-v2");
    fs::write(&rig.bin, &second).unwrap();
    let hash = rig.add();
    assert_ne!(hash, first);
    assert_eq!(rig.registry_digest(), hash);
    assert!(
        rig.listed_models().is_empty(),
        "retired levels must leave the list"
    );

    // The seat itself is untouched by the retirement: its stored
    // model is still m-a.
    assert_eq!(rig.seat_model(&agent), "m-a");
    // The ORIGINAL seat goes on after the update: a new turn is asked
    // for it (not a new seat), and its next turn runs against the new
    // binary with its stored model.
    let asked = rig.run(&[
        "agent",
        "ask",
        "--project",
        super::PROJECT,
        "--agent",
        &agent,
        "--task",
        worker["taskId"].as_str().unwrap(),
        "--from",
        SEAT_LEADER,
    ]);
    assert_eq!(asked["agentId"].as_str().unwrap(), agent);
    let second_turn = turn(&agent, asked["runId"].as_str().unwrap());
    assert!(second_turn.status.success(), "{second_turn:?}");
    assert_eq!(rig.seat_model(&agent), "m-a");
}

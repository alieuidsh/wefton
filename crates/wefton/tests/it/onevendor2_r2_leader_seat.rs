//! The leader is the person's own agent (or the person at
//! the keyboard): wefton starts no program for its seat, so no runtime is
//! needed and none may be refused for it. Every refusal on the first-run path
//! names ONE command that works when pasted.

use std::path::PathBuf;
use std::process::Output;
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::store::InsertRecord;

const PROJECT: &str = "project_11111111111111111111111111111111";

fn s(value: &str) -> JsonValue {
    JsonValue::String(value.to_owned())
}

struct Rig {
    _root: tempfile::TempDir,
    data: PathBuf,
    repo: PathBuf,
}

impl Rig {
    fn new(ready_runtimes: &[&str], catalog_rows: &[(&str, &str, &[&str])]) -> Self {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let repo = root.path().join("repo");
        std::fs::create_dir_all(data.join("runtimes")).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str]| {
            let status = wefton_testkit::git::command()
                .args(args)
                .current_dir(&repo)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        };
        git(&["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("README.md"), "seed\n").unwrap();
        git(&["add", "-A"]);
        git(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "commit",
            "-qm",
            "seed",
        ]);
        let mut entries = Vec::new();
        for runtime in ready_runtimes {
            let bin = data.join(format!("stub-{runtime}"));
            wefton_testkit::exec_fixture::write_executable(&bin, b"#!/bin/sh\necho 1.0.0\n", 0o755)
                .unwrap();
            entries.push(serde_json::json!({
                "id": runtime,
                "state": "READY",
                "path": bin.display().to_string(),
                "plugin_version": "1.0.0",
            }));
        }
        std::fs::write(
            data.join("runtimes/registry.json"),
            serde_json::json!({"version": 1, "runtimes": entries}).to_string(),
        )
        .unwrap();
        let context = wefton_feature_ports::commands::GlobalContext {
            data_dir: data.clone(),
            data_source: "test".into(),
            project: Some(PROJECT.into()),
            actor: Some("human:test".into()),
            json_output: true,
            platform: if cfg!(windows) { "win32" } else { "linux" }.into(),
        };
        let factories = wefton::n01_service_factories();
        let mut set = wefton_cli::compose::compose(&factories, &context, None)
            .unwrap_or_else(|e| panic!("compose failed: {:?}", e.cause));
        let state = set.state_inputs().unwrap().state.clone();
        state
            .store()
            .insert(
                "projects",
                &InsertRecord {
                    id: PROJECT.into(),
                    fields: [
                        ("name".into(), s("demo")),
                        ("repo".into(), s(&repo.display().to_string())),
                        ("createdAt".into(), s("2026-01-01T00:00:00.000Z")),
                        (
                            "policyRevision".into(),
                            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                                1,
                            )),
                        ),
                        (
                            "policy".into(),
                            JsonValue::Object(
                                [(
                                    "sandbox".into(),
                                    JsonValue::Object([("network".into(), s("full"))].into()),
                                )]
                                .into(),
                            ),
                        ),
                    ]
                    .into(),
                },
            )
            .unwrap();
        let catalog: Vec<JsonValue> = catalog_rows
            .iter()
            .map(|(cli, model, efforts)| {
                JsonValue::Object(
                    [
                        ("cli".into(), s(cli)),
                        ("model".into(), s(model)),
                        ("cliId".into(), s(model)),
                        (
                            "efforts".into(),
                            JsonValue::Array(efforts.iter().map(|e| s(e)).collect()),
                        ),
                    ]
                    .into(),
                )
            })
            .collect();
        state
            .store()
            .insert(
                "model-policy",
                &InsertRecord {
                    id: "policy".into(),
                    fields: [("catalog".into(), JsonValue::Array(catalog))].into(),
                },
            )
            .unwrap();
        wefton_cli::compose::close_service_set(
            &mut set,
            &wefton_contracts::platform_records::PlatformDeadline {
                operation_id: "seed-close".into(),
                phase: "close".into(),
                remaining_ms: 5_000,
                absolute_not_after_utc: None,
                clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
            },
        )
        .unwrap();
        Self {
            _root: root,
            data,
            repo,
        }
    }

    fn run(&self, args: &[&str]) -> Output {
        let mut cmd = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"));
        cmd.args(args)
            .arg("--data-dir")
            .arg(&self.data)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("WEFTON_LANG", "en")
            .env("WEFTON_RUNNER_AUTO_START", "0")
            .current_dir(&self.repo);
        wefton_testkit::test_lang::pin_child_lang_after_clear(&mut cmd);
        cmd.output().unwrap()
    }
}

fn extract_wefton_cmd(text: &str, prefix: &str) -> String {
    let start = text
        .find(prefix)
        .unwrap_or_else(|| panic!("no `{prefix}` in:\n{text}"));
    let tail = &text[start..];
    let end = [tail.find(" / "), tail.find([',', '`', '\n', ';', '('])]
        .into_iter()
        .flatten()
        .min()
        .unwrap_or(tail.len());
    tail[..end].trim().trim_end_matches('.').to_owned()
}

fn paste(rig: &Rig, cmd: &str) -> Output {
    let parts: Vec<&str> = cmd.split_whitespace().collect();
    assert_eq!(parts.first().copied(), Some("wefton"), "not wefton: {cmd}");
    rig.run(&parts[1..])
}

fn stdout_str(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr_str(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn agent_id_of(stdout: &str) -> String {
    let line = stdout
        .lines()
        .find(|line| line.contains("agentId"))
        .unwrap_or_else(|| panic!("no agentId in:\n{stdout}"));
    let val: serde_json::Value = serde_json::from_str(line).unwrap();
    val["agentId"].as_str().unwrap().to_owned()
}

#[test]
fn onevendor2_r2_leader_seat_needs_no_runtime_and_refusals_paste() {
    // 1. Muse-only: leader acquire refuses -> paste its command -> succeeds -> acquire succeeds.
    let muse = Rig::new(&["meta.muse"], &[("muse", "muse-spark-1.3", &["high"])]);
    let first_acq = muse.run(&[
        "leader",
        "acquire",
        "--project",
        PROJECT,
        "--actor",
        "human:test",
    ]);
    assert!(!first_acq.status.success(), "no leader yet must refuse");
    let spawn_hint =
        extract_wefton_cmd(&stderr_str(&first_acq), "wefton agent spawn --name <name>");
    let pasted = spawn_hint.replace("<name>", "lead");
    let seated = paste(&muse, &pasted);
    assert!(
        seated.status.success(),
        "pasted `{pasted}` must break the circle:\nstdout={}\nstderr={}",
        stdout_str(&seated),
        stderr_str(&seated)
    );
    let out = stdout_str(&seated);
    assert!(out.contains("\"seat\":true"), "{out}");
    let lead_id = agent_id_of(&out);
    let acq = muse.run(&[
        "leader",
        "acquire",
        "--agent",
        &lead_id,
        "--project",
        PROJECT,
        "--actor",
        &format!("agent:{lead_id}"),
    ]);
    assert!(acq.status.success(), "acquire: {}", stderr_str(&acq));

    // 2. Explicit --runtime meta.muse on a leader seat also succeeds (never refused).
    let muse_explicit = Rig::new(&["meta.muse"], &[("muse", "muse-spark-1.3", &["high"])]);
    let explicit = muse_explicit.run(&[
        "agent",
        "spawn",
        "--name",
        "lead",
        "--role",
        "leader",
        "--runtime",
        "meta.muse",
        "--seat",
        "--project",
        PROJECT,
        "--actor",
        "human:test",
    ]);
    assert!(explicit.status.success(), "{}", stderr_str(&explicit));

    // 3. ZERO runtimes READY: seating a leader needs no runtime at all.
    let empty = Rig::new(&[], &[]);
    let empty_lead = empty.run(&[
        "agent",
        "spawn",
        "--role",
        "leader",
        "--seat",
        "--project",
        PROJECT,
        "--actor",
        "human:test",
    ]);
    assert!(
        empty_lead.status.success(),
        "leader seat with zero runtimes READY must succeed:\nstdout={}\nstderr={}",
        stdout_str(&empty_lead),
        stderr_str(&empty_lead)
    );
    assert!(stdout_str(&empty_lead).contains("\"seat\":true"));

    // 4. With a runtime READY and no leader yet: worker spawn refuses naming
    //    `wefton agent spawn --role leader ...`; pasting that command verbatim
    //    succeeds and creates a leader seat with no runtime.
    let muse_no_lead = Rig::new(&["meta.muse"], &[("muse", "muse-spark-1.3", &["high"])]);
    let worker_refused = muse_no_lead.run(&[
        "agent",
        "spawn",
        "--name",
        "w",
        "--task-title",
        "work",
        "--project",
        PROJECT,
        "--actor",
        "human:test",
    ]);
    assert!(!worker_refused.status.success());
    let verbatim = extract_wefton_cmd(
        &stderr_str(&worker_refused),
        "wefton agent spawn --role leader",
    );
    let lead_verbatim = paste(&muse_no_lead, &verbatim);
    assert!(
        lead_verbatim.status.success(),
        "pasted verbatim `{verbatim}` failed:\nstdout={}\nstderr={}",
        stdout_str(&lead_verbatim),
        stderr_str(&lead_verbatim)
    );
    assert!(stdout_str(&lead_verbatim).contains("\"seat\":true"));

    // 5. agy serves reviewer on Linux.
    #[cfg(target_os = "linux")]
    {
        let agy = Rig::new(
            &["google.agy"],
            &[
                ("agy", "gemini-4-neon", &["high"]),
                ("agy", "gemini-4-carbon", &["high"]),
            ],
        );
        let agy_lead = agy.run(&[
            "agent",
            "spawn",
            "--name",
            "lead",
            "--role",
            "leader",
            "--seat",
            "--project",
            PROJECT,
            "--actor",
            "human:test",
        ]);
        assert!(agy_lead.status.success(), "{}", stderr_str(&agy_lead));
        let agy_rev = agy.run(&[
            "agent",
            "spawn",
            "--name",
            "rev",
            "--role",
            "reviewer",
            "--runtime",
            "google.agy",
            "--model",
            "gemini-4-carbon",
            "--effort",
            "high",
            "--seat",
            "--project",
            PROJECT,
            "--actor",
            "human:test",
        ]);
        assert!(
            agy_rev.status.success(),
            "google.agy must be allowed as reviewer:\n{}",
            stderr_str(&agy_rev)
        );
    }
}

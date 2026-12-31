//! ACCEPTANCE:
#![cfg(all(target_os = "linux", feature = "test-runtime"))]
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{fs, path::Path};
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::{InsertRecord, StorePort};
const PROJECT: &str = "project_11111111111111111111111111111111";
const DEMO: &str = include_str!("fixtures/acp_demo.json");
fn digest_bytes(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn number(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

fn object<const N: usize>(fields: [(&str, JsonValue); N]) -> JsonValue {
    JsonValue::Object(fields.map(|(key, value)| (key.to_owned(), value)).into())
}

fn put<const N: usize>(
    store: &dyn StorePort,
    collection: &str,
    id: &str,
    fields: [(&str, JsonValue); N],
) {
    store
        .insert(
            collection,
            &InsertRecord {
                id: id.into(),
                fields: fields.map(|(key, value)| (key.to_owned(), value)).into(),
            },
        )
        .unwrap();
}

pub(super) fn compose(root: &Path) -> wefton_cli::compose::ServiceSet {
    let context = GlobalContext {
        data_dir: root.into(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: true,
        platform: if cfg!(windows) { "win32" } else { "linux" }.into(),
    };
    wefton_cli::compose::compose(&wefton::n01_service_factories(), &context, None)
        .unwrap_or_else(|error| panic!("compose failed: {:?}", error.cause))
}

pub(super) const SEAT_LEADER: &str = "agent_22222222222222222222222222222222";

/// Seats the leader the refusal names: the leader is the person's own
/// agent and takes no runtime (a community runtime cannot take the
/// leader role on linux), so the fixture seats the row itself — a seat
/// queues no turn and launches nothing — and the caller elects it with
/// `leader acquire`, then spawns with --from.
pub(super) fn seat_leader(data: &Path, project: &str, runtime: &str) {
    let mut services = compose(data);
    put(
        services
            .state_inputs()
            .unwrap()
            .state
            .project_store(project)
            .unwrap(),
        "agents",
        SEAT_LEADER,
        [
            ("projectId", text(project)),
            ("role", text("leader")),
            ("name", text("lead")),
            ("status", text("IDLE")),
            ("runtimePluginId", text(runtime)),
            ("createdAt", text("2026-01-01T00:00:00.000Z")),
            (
                "modelSelection",
                object([("model", text("cell")), ("effort", text("cell"))]),
            ),
        ],
    );
    close(&mut services);
}

pub(super) fn close(services: &mut wefton_cli::compose::ServiceSet) {
    use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
    wefton_cli::compose::close_service_set(
        services,
        &PlatformDeadline {
            operation_id: "close-fixture".into(),
            phase: "close".into(),
            remaining_ms: 5_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
    )
    .unwrap();
}

pub(super) fn seed_project_state(root: &Path, workspace: &Path, budget: u64) {
    seed_with_limits(root, workspace, object([("totalMs", number(budget))]));
}

pub(super) fn nested_bwrap_available() -> bool {
    static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        let probe = std::process::Command::new("/usr/bin/bwrap")
            .args([
                "--die-with-parent",
                "--unshare-pid",
                "--ro-bind",
                "/",
                "/",
                "true",
            ])
            .output();
        match probe {
            Ok(output) if output.status.success() => true,
            result => {
                if std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_some_and(|v| v == "1") {
                    panic!(
                        "WEFTON_REQUIRE_REAL_BWRAP=1 but nested bubblewrap cannot run: {result:?}"
                    );
                }
                eprintln!("SKIP community add test: nested bubblewrap unavailable: {result:?}");
                false
            }
        }
    })
}

fn seed_with_limits(root: &Path, workspace: &Path, timeouts: JsonValue) {
    let mut services = compose(root);
    let state = &services.state_inputs().unwrap().state;
    #[cfg(target_os = "linux")]
    let bwrap =
        fs::canonicalize("/usr/bin/bwrap").expect("a working native Bubblewrap is required");
    let sandbox = object([
        (
            "runtime",
            text(if cfg!(windows) { "mxc" } else { "bubblewrap" }),
        ),
        #[cfg(target_os = "linux")]
        ("executable", text(bwrap.to_str().unwrap())),
        #[cfg(target_os = "linux")]
        ("image", text("name:tag")),
        ("network", text("none")),
    ]);
    put(
        state.store(),
        "projects",
        PROJECT,
        [
            ("name", text("project")),
            ("repo", text(workspace.to_str().unwrap())),
            ("policyRevision", number(1)),
            (
                "policy",
                object([
                    ("limits", object([("timeouts", timeouts)])),
                    (
                        "sandbox",
                        if cfg!(windows) {
                            object([("network", text("none"))])
                        } else {
                            sandbox
                        },
                    ),
                ]),
            ),
            ("createdAt", text("2026-01-01T00:00:00.000Z")),
        ],
    );
    if state
        .store()
        .get("effect-authorization", "current")
        .unwrap()
        .is_none()
    {
        put(
            state.store(),
            "effect-authorization",
            "current",
            [
                ("authorizationRevision", number(1)),
                ("roleGrants", object([])),
            ],
        );
    }
    let _ = state.store().delete("model-policy", "policy", None);
    close(&mut services);
}
#[test]
fn real_iso_installed_community_turn() {
    lifecycle("ok");
}
#[test]
fn real_iso_installed_permission_and_canary() {
    for scenario in ["permission_no_options", "permission", "canary"] {
        lifecycle(scenario);
    }
}
#[test]
fn real_iso_installed_handshake_drift() {
    lifecycle("drift");
    lifecycle("drift_model");
}
#[test]
fn real_iso_grandchild_stops_on_fence_loss() {
    lifecycle("grandchild");
}
#[test]
fn real_iso_installed_hostile_project_link() {
    lifecycle("hostile_link");
}
#[test]
fn real_iso_installed_cancel() {
    lifecycle("cancel");
}
fn lifecycle(scenario: &str) {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let data = dir.join("data");
    let home = dir.join("home");
    let repo = dir.join("repo");
    for p in [&data, &home, &repo, &home.join(".demo")] {
        fs::create_dir(p).unwrap();
    }
    if let Some(copy) = std::env::var_os("WEFTON_TEST_FIXTURE_DB") {
        fs::copy(copy, data.join("wefton.db")).unwrap();
    }
    fs::write(
        data.join("sandbox.json"),
        r#"{"runtime":"bubblewrap","executable":"/usr/bin/bwrap"}"#,
    )
    .unwrap();
    let budget = deadlines::setup(&data, &repo, scenario);
    let cli = std::env::var_os("WEFTON_TEST_INSTALLED_BIN")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_wefton").into());
    let command = |args: &[&str]| {
        let mut cmd = wefton_testkit::command_from(&cli);
        cmd.env_clear();
        cmd.env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0");
        cmd.env("HOME", &home)
            .env("PATH", "/usr/bin:/bin")
            .current_dir(dir)
            .args(args)
            .args(["--json", "--data-dir"])
            .arg(&data);
        if args != ["status"] && args.first() != Some(&"doctor") {
            cmd.args(["--actor", "human:tester"]);
        }
        wefton_testkit::test_lang::pin_child_lang_after_clear(&mut cmd);
        cmd
    };
    let call = |args: &[&str]| {
        let o =
            super::harness::ext::run_command_timeout(&mut command(args), deadlines::outer(budget))
                .unwrap();
        println!(
            "{scenario} {args:?} {} {} {}",
            o.status,
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        );
        o
    };
    let run = |args: &[&str]| {
        let o = call(args);
        assert!(o.status.success());
        serde_json::from_slice::<Value>(&o.stdout)
            .or_else(|_| {
                serde_json::from_slice::<Value>(
                    o.stdout
                        .trim_ascii_end()
                        .rsplit(|b| *b == b'\n')
                        .next()
                        .unwrap(),
                )
            })
            .unwrap()
    };
    let refuse = |args: &[&str], reason: &str| {
        let o = call(args);
        assert!(
            !o.status.success() && String::from_utf8_lossy(&o.stderr).contains(reason),
            "{o:?}"
        );
    };
    let bin = dir.join("wefton-fake-acp");
    fs::copy(env!("CARGO_BIN_EXE_wefton-fake-acp"), &bin).unwrap();
    fs::write(dir.join("demo.bundle"), b"bundle").unwrap();
    let mut manifest: Value = serde_json::from_str(DEMO).unwrap();

    manifest["launch"]["args"] = serde_json::json!(["--trace-methods", scenario]);
    if matches!(scenario, "grandchild" | "expiry") {
        manifest["launch"]["args"] =
            serde_json::json!(["--trace-methods", "--stall", "grandchild"]);
    }
    if scenario == "canary" {
        let peer = home.join(".peer/control");
        let private = home.join(".ssh/id_test");
        let other = home.join(".copilot/config.json");
        for path in [&private, &other, &peer] {
            fs::create_dir(path.parent().unwrap()).unwrap();
            fs::write(path, "synthetic").unwrap();
        }
        manifest["launch"]["args"] = serde_json::json!([
            "--trace-methods",
            scenario,
            peer,
            private,
            other,
            data.join("community-admissions.json"),
            data.join("wefton.db"),
            "/auth/methods",
            "/opt/wefton/demo.bundle"
        ]);
    }
    variants::configure(scenario, &mut manifest);
    paths::prepare_login_case(scenario, &home, &mut manifest);
    let runtime = manifest["id"].as_str().unwrap();
    let login_store = data.join("logins/community").join(runtime);
    let trace = login_store.join("methods");
    fs::write(dir.join("manifest.json"), manifest.to_string()).unwrap();
    let hash = digest_bytes(&fs::read(&bin).unwrap());
    run(&[
        "runtime",
        "community",
        "add",
        "--manifest",
        dir.join("manifest.json").to_str().unwrap(),
        "--runtime-binary",
        bin.to_str().unwrap(),
        "--pin-sha256",
        &hash,
        "--accept-unverified",
    ]);
    if scenario == "peer" {
        let peer = dir.join("other");
        fs::copy(&bin, &peer).unwrap();
        fs::create_dir(home.join(".other")).unwrap();
        fs::write(
            dir.join("other.json"),
            DEMO.replace("unverified.demo", "unverified.other")
                .replace("~/.demo", "~/.other"),
        )
        .unwrap();
        run(&[
            "runtime",
            "community",
            "add",
            "--manifest",
            "other.json",
            "--runtime-binary",
            peer.to_str().unwrap(),
            "--pin-sha256",
            &hash,
            "--accept-unverified",
        ]);
        fs::write(peer, b"stale").unwrap();
        assert!(
            run(&["status"])["runtime_admissions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["reason"] == "runtime_binary_changed")
        );
    }
    if scenario == "peer" {
        variants::reset_access(&dir.join("other"));
    }
    if scenario == "health" {
        let row = &run(&["status"])["runtime_admissions"][0];
        assert_eq!(row["login_health"], "unknown");
        assert_eq!(row["login_hint"], "Run demo login.");
    }
    // The leader is the person's own agent: it takes the seat with
    // `leader acquire`, no runtime — a community runtime cannot take the
    // leader role on linux — then the worker spawns with --from. The
    // seat exists before the probes that need a sender.
    seat_leader(&data, PROJECT, runtime);
    let acquired = run(&["leader", "acquire", "--project", PROJECT]);
    assert_eq!(acquired["leaderId"].as_str().unwrap(), SEAT_LEADER);
    let leader = serde_json::json!({"agentId": SEAT_LEADER});
    let spawn = |model, role| {
        [
            "agent",
            "spawn",
            "--project",
            PROJECT,
            "--name",
            "other",
            "--role",
            role,
            "--runtime",
            runtime,
            "--model",
            model,
            "--effort",
            "high",
            "--task-title",
            "test",
            // A title alone queues no turn; the text is the work.
            "--task-text",
            "Reply OK",
        ]
    };
    // A model no list holds is accepted at spawn, with the notice that
    // says it was not checked; the runtime refuses it at its own start
    // with a clear reason.
    let unknown_model = |model: &str| {
        let args = [
            "agent",
            "spawn",
            "--project",
            PROJECT,
            "--name",
            "other",
            "--role",
            "worker",
            "--runtime",
            runtime,
            "--model",
            model,
            "--effort",
            "high",
            "--task-title",
            "test",
            // A title alone queues no turn; the text is the work.
            "--task-text",
            "Reply OK",
            "--from",
            leader["agentId"].as_str().unwrap(),
        ]
        .to_vec();
        let started = run(&args);
        assert!(
            started["modelNotChecked"]
                .as_str()
                .is_some_and(|note| note.contains("not checked")),
            "{started}"
        );
        let before = fs::read(&trace).ok();
        refuse(
            &[
                "session",
                "run",
                "--once",
                "--write",
                "--project",
                PROJECT,
                "--agent",
                started["agentId"].as_str().unwrap(),
                "--run-id",
                started["runId"].as_str().unwrap(),
            ],
            "model_retirement_hold",
        );
        assert_eq!(
            fs::read(&trace).ok(),
            before,
            "an unoffered pin reached ACP"
        );
    };
    if scenario == "ok" {
        let status = run(&["status"]);
        assert_eq!(status["runtime_admissions"][0]["runtime_tier"], "community");
        assert!(status["runtime_admissions"][0]["warning_zh_tw"].is_string());
        let listed = run(&["runtime", "community", "list"]);
        assert_eq!(listed[0]["runtime_admission"], "community");
        assert!(listed[0]["warning_zh_tw"].is_string());
        let mut auto = spawn("m-a", "worker").to_vec();
        auto.drain(8..10);
        refuse(&auto, "dispatch_no_runtime");
        refuse(&spawn("m-a", "reviewer"), "community_reviewer_not_gating");
        for (p, reason) in [
            (&bin, "runtime_binary_changed"),
            (&dir.join("demo.bundle"), "runtime_binary_changed"),
            (
                &data.join("runtimes/community/demo.json"),
                "community_manifest_changed",
            ),
        ] {
            let before = fs::read(p).unwrap();
            let mut changed = before.clone();
            changed.push(1);
            fs::write(p, changed).unwrap();
            refuse(&spawn("m-a", "worker"), reason);
            fs::write(p, before).unwrap();
        }
        let store = data.join("community-admissions.json");
        let before = fs::read(&store).unwrap();
        for bad in ["[]", "bad json"] {
            fs::write(&store, bad).unwrap();
            refuse(&spawn("m-a", "worker"), "selected_launch_unverified");
        }
        fs::write(&store, before).unwrap();
        assert!(!trace.exists());
    }
    if scenario.ends_with("_effort") {
        // The preflight probes the effort refusal, which is role-independent:
        // a leader can no longer be spawned on this runtime by design, so the
        // effort omission is probed on a worker instead of the leader.
        choices::preflight(
            &data,
            spawn("m-a", "worker").to_vec(),
            call,
            scenario == "policy_effort",
        );
    }
    let choose = |args: &[&str]| {
        let mut args = args.to_vec();
        if matches!(scenario, "none" | "omitted" | "policy_effort") {
            let i = args.iter().position(|a| *a == "--effort").unwrap();
            args.drain(i..i + 2);
        }
        if scenario == "flag_effort" {
            let i = args.iter().position(|a| *a == "high").unwrap();
            args[i] = "low";
        }
        if matches!(scenario, "none" | "parser") {
            let i = args.iter().position(|a| *a == "--model").unwrap();
            args.drain(i..i + 2);
        }
        run(&args)
    };
    if scenario == "none" {
        refuse(&spawn("m-a", "worker"), "runtime_model_id_unconfirmed");
    }
    if scenario == "parser" {
        unknown_model("m-c");
    }
    if scenario == "file_presence" {
        let row = &run(&["status"])["runtime_admissions"][0];
        assert_eq!(row["ready"], false);
        assert_eq!(row["reason"], "acp_auth_required");
        refuse(&spawn("m-a", "worker"), "acp_auth_required");
        assert!(!trace.exists());
        fs::write(login_store.join("ready"), "yes").unwrap();
    }
    // The worker spawns with --from the leader seated above.
    let worker = choose(&[
        "agent",
        "spawn",
        "--project",
        PROJECT,
        "--name",
        "demo",
        "--role",
        "worker",
        "--runtime",
        runtime,
        "--model",
        "m-b",
        "--effort",
        "high",
        "--task-title",
        "test",
        "--task-text",
        "Reply OK",
        "--from",
        leader["agentId"].as_str().unwrap(),
    ]);
    let agent = worker["agentId"].as_str().unwrap();
    let turn = |id| {
        [
            "session",
            "run",
            "--once",
            "--write",
            "--project",
            PROJECT,
            "--agent",
            agent,
            "--run-id",
            id,
        ]
    };
    if matches!(scenario, "canary" | "invalid_peer") {
        paths::add_peer(dir, scenario == "canary", call);
    }
    if matches!(scenario, "no_login" | "shared") {
        paths::add_peer(dir, true, call);
    }
    let mut first = turn(worker["runId"].as_str().unwrap()).to_vec();
    if paths::check_login_case(scenario, &home, &data, || call(&first)) {
        return;
    }
    if scenario.starts_with("override") {
        first.extend(["--model", "M-A", "--effort", "low"]);
    }
    if scenario == "hung_start" {
        deadlines::check_hung_start(|| call(&first));
        return;
    }
    if matches!(scenario, "auth" | "auth_replace") {
        auth::check(
            dir,
            &first,
            (&leader, &worker),
            call,
            run,
            scenario == "auth_replace",
        );
        return;
    }
    if scenario == "ok" {
        let mut bad = spawn("m-a", "worker");
        let i = bad.iter().position(|v| *v == "high").unwrap();
        bad[i] = "xhigh";
        refuse(&bad, "effort_not_supported");
        let usage = run(&["usage", "status", "--project", PROJECT]);
        assert_eq!(
            usage["runtime_admissions"][0]["quota_reason"],
            "unsupported"
        );
        assert_eq!(usage["runtime_admissions"][0]["quota_zh_tw"], "不支援");
        let task = run(&["task", "show", worker["taskId"].as_str().unwrap()]);
        assert_eq!(task["runtime_tier"], "community");
        assert!(task["warning_en"].is_string());
        // A host alias introduced after admission has no bearing on guest mounts.
        let login = home.join(".demo");
        fs::remove_dir(&login).unwrap();
        std::os::unix::fs::symlink(&data, &login).unwrap();
        // Revalidate the same previously spawned work at session open.
        for (path, reason) in [
            (&bin, "runtime_binary_changed"),
            (&dir.join("demo.bundle"), "runtime_binary_changed"),
            (
                &data.join("runtimes/community/demo.json"),
                "community_manifest_changed",
            ),
        ] {
            let before = fs::read(path).unwrap();
            let mut after = before.clone();
            after.push(b'x');
            fs::write(path, after).unwrap();
            refuse(&first, reason);
            fs::write(path, before).unwrap();
        }
        assert!(!trace.exists());
        // Spawn records the unchecked choice. Turn admission sees the
        // populated runtime catalogue and pauses the unoffered pin.
        unknown_model("m-c");
    }
    if matches!(scenario, "cancel" | "grandchild" | "expiry") {
        variants::cancel(&login_store, &trace, &data, agent, scenario, || {
            call(&first)
        });
        return;
    }
    if scenario.starts_with("drift") {
        refuse(
            &first,
            if scenario == "drift" {
                "community_identity_changed"
            } else {
                "runtime_model_id_unconfirmed"
            },
        );
        assert!(
            !fs::read_to_string(trace)
                .unwrap()
                .contains("session/prompt")
        );
        return;
    }
    if scenario == "hostile_link" {
        // A link of the project that leads into the sandbox's own paths: nothing starts.
        let seat = data.join("worktrees").join(PROJECT).join("demo");
        fs::create_dir(seat.join("payload")).unwrap();
        std::os::unix::fs::symlink("/work/payload", seat.join(".codex")).unwrap();
        refuse(&first, "the link `.codex`");
        assert!(
            !fs::read_to_string(trace)
                .unwrap_or_default()
                .contains("session/prompt")
        );
        return;
    }
    let output = call(&first);
    if scenario == "health" {
        assert_eq!(
            run(&["status"])["runtime_admissions"][0]["login_health"],
            "ok"
        );
    }
    assert!(
        output.status.success(),
        "status: {}\nstdout: {}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("l1_instruction_file_unsupported")
            && stdout.contains(r#""runtime_tier":"community""#)
    );
    // The gate follows the role: this turn runs --write, so a /work
    // read and a /work edit are both allowed without a rejection. An
    // edit whose options offer no usable choice still cancels.
    if scenario == "permission_read" || scenario == "permission" {
        assert!(!String::from_utf8_lossy(&output.stderr).contains("acp_permission_rejected"));
    } else if scenario.starts_with("permission") {
        let reason = match scenario {
            "permission_unknown" => "UnknownSession",
            "permission_null" => "UnparseableRequest",
            _ => "NoMatchingOption",
        };
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(reason)
                && String::from_utf8_lossy(&output.stderr).contains("runtime=unverified.demo"),
            "{output:?}"
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stderr)
                .matches("acp_permission_rejected")
                .count(),
            1
        );
    }
    let methods = fs::read_to_string(&trace).unwrap();
    assert!(
        methods.contains("session/new") && methods.contains("session/prompt"),
        "{methods}"
    );
    let mut services = compose(&data);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    let turns = store
        .list("host-run-records", &|r| {
            r.fields.get("agentId") == Some(&text(agent))
        })
        .unwrap();
    assert!(
        turns.iter().any(|r| r.fields.get("runtime_tier")
            == Some(&JsonValue::String("community".into()))
            && r.fields.contains_key("warning_zh_tw")),
        "{turns:?}"
    );
    if scenario == "records" {
        assert!(turns.len() >= 4);
        for row in &turns {
            assert_eq!(
                row.fields.get("runtime_tier"),
                Some(&text("community")),
                "{row:?}"
            );
            assert!(
                row.fields.contains_key("warning_en")
                    && row.fields.contains_key("warning_zh_tw")
                    && row.fields.get("runtime_admission") == Some(&text("community"))
            );
        }
    }
    let replies = store.list("reply-settlements", &|_| true).unwrap();
    assert_eq!(replies.len(), 1);
    let Some(JsonValue::String(reply)) = replies[0].fields.get("reply") else {
        panic!("missing reply")
    };
    if scenario == "peer" {
        variants::assert_unread(&dir.join("other"));
    }
    println!("{scenario} reply={reply}");
    match scenario {
        "permission" => assert!(reply.contains("allow"), "{reply}"),
        "override_only" => {
            assert!(
                reply.contains("--model=m-a") && reply.contains("--effort=l"),
                "{reply}"
            );
        }
        "override" => {
            assert!(
                methods.contains("session/new env /auth /var/lib/wefton-state /auth"),
                "{methods}"
            );
            let doc: Value = serde_json::from_str(reply).unwrap();
            assert_eq!(
                doc["argv"],
                serde_json::json!([
                    "--trace-methods",
                    "effort",
                    "--effort=l",
                    "--model=m-a",
                    "--",
                    "tail"
                ])
            );
        }
        "parser" => {
            // Nobody named a model: the vendor default decides, so the
            // session is not told a discovered name.
            assert!(!methods.contains("session/set_model"));
            assert!(!reply.contains("--chosen=m-a"), "{reply}");
        }
        "policy_effort" | "flag_effort" => assert!(reply.contains("--effort=l"), "{reply}"),
        "none" => assert!(!methods.contains("session/set_")),
        "permission_read" => assert!(reply.contains("allow"), "{reply}"),
        s if s.starts_with("permission_") => {
            assert!(reply.contains("cancelled"), "{reply}")
        }
        "canary" => {
            let report: Value = serde_json::from_str(reply).unwrap();
            let readable = report["canary"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r["readable"].as_bool().unwrap())
                .collect::<Vec<_>>();
            assert_eq!(readable, [false, false, false, false, false, true, true]);
            let refused = libc::EPERM;
            assert_eq!(
                report["keys"],
                serde_json::json!([refused, refused, refused])
            );
        }
        _ => assert!(reply.contains("fake-acp chunk one") && reply.contains("fake-acp chunk two")),
    }
    close(&mut services);
    if scenario.starts_with("mount_")
        || matches!(
            scenario,
            "ok" | "history" | "receipt" | "none" | "omitted" | "override" | "dash" | "parser"
        )
    {
        let next = run(&[
            "agent",
            "ask",
            "--project",
            PROJECT,
            "--agent",
            agent,
            "--task",
            worker["taskId"].as_str().unwrap(),
            "--from",
            leader["agentId"].as_str().unwrap(),
        ]);
        let mut resume = turn(next["runId"].as_str().unwrap()).to_vec();
        resume.extend(["--context", "continue"]);
        if scenario.starts_with("mount_") {
            paths::check_mount(scenario, &data, agent, || call(&resume));
            return;
        }
        if scenario == "override" {
            resume.extend(["--model", "m-a", "--effort", "low"]);
        }
        if scenario == "receipt" {
            manifest["models"]["discover"] = serde_json::json!({"kind":"static","ids":["m-a"]});
            fs::write(dir.join("manifest.json"), manifest.to_string()).unwrap();
            run(&[
                "runtime",
                "community",
                "add",
                "--manifest",
                "manifest.json",
                "--runtime-binary",
                bin.to_str().unwrap(),
                "--pin-sha256",
                &hash,
                "--accept-unverified",
            ]);
            let before = fs::read_to_string(&trace).unwrap();
            refuse(&resume, "model_retirement_hold");
            let after = fs::read_to_string(&trace).unwrap();
            assert_eq!(after, before, "the withdrawn choice reached ACP");
            return;
        }
        run(&resume);
        if scenario == "override" {
            variants::other_effort(&run, &trace, &resume, (&leader, &worker));
            let mut services = compose(&data);
            let store = services
                .state_inputs()
                .unwrap()
                .state
                .project_store(PROJECT)
                .unwrap();
            assert!(store.list("reply-settlements",&|r|matches!(r.fields.get("reply"),Some(JsonValue::String(reply)) if reply.contains("--effort=h") && reply.contains("--model=m-a"))).unwrap().len()==1);
            close(&mut services);
        }
        let methods = fs::read_to_string(&trace).unwrap();
        assert!(methods.contains("session/load"), "{methods}");
        if scenario == "override" {
            assert!(
                methods.contains("session/load env /auth /var/lib/wefton-state /auth"),
                "{methods}"
            );
        }
        let slug = runtime.strip_prefix("unverified.").unwrap();
        let published = data.join(format!("runtimes/community/{slug}.json"));
        assert!(published.is_file());
        run(&["runtime", "community", "remove", "--runtime", runtime]);
        if scenario == "history" {
            let task = run(&["task", "show", worker["taskId"].as_str().unwrap()]);
            assert_eq!(task["runtime_tier"], "community");
            assert!(task["warning_zh_tw"].is_string());
        }
        assert_eq!(
            run(&["runtime", "community", "list"]),
            serde_json::json!([])
        );
        assert!(!published.try_exists().unwrap(), "{published:?}");
        assert!(
            !fs::read_to_string(data.join("runtimes/registry.json"))
                .unwrap()
                .contains(runtime)
        );
        assert!(!call(&spawn("m-a", "worker")).status.success());
    }
}

use admission::AddFixture;
mod admission;
mod auth;
mod choices;
mod deadlines;
mod paths;
#[cfg(target_os = "linux")]
mod takeover;
mod variants;
#[cfg(debug_assertions)]
mod verified;

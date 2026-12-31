//! ACCEPTANCE:
//! The test-runtime debug floor pins a local ACP script to both reviewed
//! protocols. Release builds never compile that floor.
use super::*;
use std::os::unix::fs::PermissionsExt;
use wefton_plugins::registry::n01_runtime_ready::{ReadyRuntime, mark_ready};

#[test]
fn real_iso_installed_reviewed_acp() {
    reviewed(false, false)
}
#[test]
fn real_iso_reviewed_sign_in_recovers_on_next_open() {
    reviewed(true, false)
}
#[test]
fn real_iso_directory_free_peers_ignore_unresolved_reservations() {
    reviewed(true, true)
}
fn reviewed(seed: bool, peer: bool) {
    let f = AddFixture::new();
    let repo = f.dir.join("repo");
    fs::create_dir(&repo).unwrap();
    fs::write(
        f.data.join("sandbox.json"),
        r#"{"runtime":"bubblewrap","executable":"/usr/bin/bwrap"}"#,
    )
    .unwrap();
    seed_project_state(&f.data, &repo, deadlines::REVIEWED_MS);
    let mut services = compose(&f.data);
    let state = &services.state_inputs().unwrap().state;
    let mut rows = Vec::new();
    for id in ["github.copilot", "xai.grok"] {
        let slug = id.split('.').next_back().unwrap();
        fs::create_dir(f.home.join(format!(".{slug}"))).unwrap();
        let bin = f.dir.join(slug);
        let bytes: &[u8] = if slug == "copilot" {
            include_bytes!("../fixtures/reviewed_acp_copilot.py")
        } else {
            include_bytes!("../fixtures/reviewed_acp_grok.py")
        };
        fs::write(&bin, bytes).unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
        let manifest = object([
            ("kind", text("AgentRuntimePlugin")),
            ("metadata", object([("id", text(id))])),
        ]);
        mark_ready(
            state.filesystem(),
            &ReadyRuntime {
                id,
                plugin_version: "1.0.0",
                binary_path: bin.to_str().unwrap(),
                digest: &digest_bytes(bytes),
                actor: "human:tester",
                manifest: &manifest,
                tested_at: std::time::SystemTime::now(),
                data_dir_identity: f.data.to_str().unwrap(),
                schema_hash: Some(&"a".repeat(64)),
                source_path: None,
                outside_sandbox: true,
            },
        )
        .unwrap();
        rows.push(object([
            ("model", text("m-b")),
            ("cli", text(id)),
            ("cliId", text("m-b")),
            ("efforts", JsonValue::Array(vec![text("high")])),
        ]));
    }
    // Seed Copilot and Grok sign-ins inside wefton's own store (`0700`/`0600`),
    // never in the person's `$HOME`.
    let logins = f.data.join("logins");
    let copilot_dir = logins.join("github.copilot");
    let grok_dir = logins.join("xai.grok");
    fs::create_dir_all(&copilot_dir).unwrap();
    fs::create_dir_all(&grok_dir).unwrap();
    fs::set_permissions(&logins, fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(&copilot_dir, fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(&grok_dir, fs::Permissions::from_mode(0o700)).unwrap();
    const COPILOT_SIGNED_IN: &str = r#"{"authTokens":{"user1":{"token":"t"}}}"#;
    let copilot_config = copilot_dir.join("config.json");
    fs::write(&copilot_config, COPILOT_SIGNED_IN).unwrap();
    fs::set_permissions(&copilot_config, fs::Permissions::from_mode(0o600)).unwrap();
    let grok_auth = grok_dir.join("auth.json");
    fs::write(&grok_auth, "{\"refresh_token\":\"rt-1\"}").unwrap();
    fs::set_permissions(&grok_auth, fs::Permissions::from_mode(0o600)).unwrap();
    if seed {
        put(
            state.store(),
            "model-policy",
            "policy",
            [("catalog", JsonValue::Array(rows))],
        );
    }
    close(&mut services);
    if seed && !peer {
        // A different runtime owns a login folder. Its reserved-path
        // checks must not stop either reviewed worker from signing in.
        let o = f.add(DEMO);
        assert!(o.status.success(), "{o:?}");
    }
    std::os::unix::fs::symlink("missing", f.home.join(".aws")).unwrap();
    if peer {
        let mut m: Value = serde_json::from_str(DEMO).unwrap();
        m["login"]["linux"] = "env_key".into();
        m["login"]["windows"] = "env_key".into();
        let o = f.add(&m.to_string());
        assert!(o.status.success(), "{o:?}");
    }
    let run = |args: &[&str]| {
        let mut cmd = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"));
        cmd.env_clear();
        cmd.env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0");
        cmd.env("HOME", &f.home)
            .env("PATH", "/usr/bin:/bin")
            .env("WEFTON_TEST_RUNTIME_LIST", "reviewed-acp")
            .current_dir(&f.dir)
            .args(args)
            .args(
                (args != ["status"])
                    .then_some(["--actor", "human:tester"])
                    .into_iter()
                    .flatten(),
            )
            .args(["--json", "--data-dir"])
            .arg(&f.data);
        wefton_testkit::test_lang::pin_child_lang_after_clear(&mut cmd);
        let o = super::super::harness::ext::run_command_timeout(
            &mut cmd,
            deadlines::outer(deadlines::REVIEWED_MS),
        )
        .unwrap();
        if args.first() == Some(&"session")
            && fs::read_to_string(&copilot_config)
                .is_ok_and(|content| content.contains("signed-out"))
        {
            assert!(
                !o.status.success()
                    && String::from_utf8_lossy(&o.stderr).contains("acp_auth_required"),
                "{o:?}"
            );
            return Value::Null;
        }
        if !seed && args.contains(&"xai.grok") && args.contains(&"--effort") {
            // Grok offers only the levels it was found to have: this one has
            // none, so a level is refused before anything is written.
            let said = [&o.stdout[..], &o.stderr[..]].concat();
            let said = String::from_utf8_lossy(&said);
            assert!(
                !o.status.success()
                    && said.contains("effort_not_supported")
                    && said.contains("flag"),
                "{o:?}"
            );
            return Value::Null;
        }
        // An unlisted model is refused at spawn: the one start
        // function answers, like the turn would.
        if args.contains(&"m-c") {
            assert!(
                !o.status.success()
                    && String::from_utf8_lossy(&o.stderr).contains("model_not_in_catalog"),
                "{o:?}"
            );
            return Value::Null;
        }
        assert!(o.status.success(), "{args:?} {o:?}");
        if args == ["status"] {
            return serde_json::from_slice(&o.stdout).unwrap();
        }
        serde_json::from_slice::<Value>(
            o.stdout
                .trim_ascii_end()
                .rsplit(|b| *b == b'\n')
                .next()
                .unwrap(),
        )
        .unwrap()
    };
    if !seed {
        run(&[
            "agent",
            "spawn",
            "--project",
            PROJECT,
            "--name",
            "nope",
            "--role",
            "worker",
            "--runtime",
            "github.copilot",
            "--model",
            "m-c",
            "--task-title",
            "unlisted",
            // A title alone queues no turn; the text is the work.
            "--task-text",
            "Reply OK",
        ]);
    }
    let leader = run(&[
        "agent",
        "spawn",
        "--project",
        PROJECT,
        "--name",
        "main",
        "--role",
        "leader",
        "--runtime",
        "github.copilot",
        "--model",
        "m-b",
        "--effort",
        "high",
        "--task-title",
        "lead",
    ]);
    assert_eq!(leader["runtime_admission"], "signed");
    if peer {
        let worker = run(&[
            "agent",
            "spawn",
            "--project",
            PROJECT,
            "--name",
            "worker",
            "--role",
            "worker",
            "--runtime",
            "unverified.demo",
            "--model",
            "m-a",
            "--task-title",
            "ask",
            "--task-text",
            "reply please",
            "--from",
            leader["agentId"].as_str().unwrap(),
        ]);
        run(&[
            "session",
            "run",
            "--once",
            "--write",
            "--project",
            PROJECT,
            "--agent",
            worker["agentId"].as_str().unwrap(),
            "--run-id",
            worker["runId"].as_str().unwrap(),
        ]);
    }
    for (id, slug) in [("github.copilot", "copilot"), ("xai.grok", "grok")] {
        let mut worker_args = vec![
            "agent",
            "spawn",
            "--project",
            PROJECT,
            "--name",
            slug,
            "--role",
            "worker",
            "--runtime",
            id,
            "--model",
            "m-b",
            "--task-title",
            "ask",
            "--task-text",
            "reply please",
            "--from",
            leader["agentId"].as_str().unwrap(),
        ];
        if !seed {
            worker_args.drain(10..12);
        }
        if !seed && slug == "grok" {
            let before = choices::counts(&f.data);
            let mut unsupported = worker_args.clone();
            unsupported.extend(["--effort", "high"]);
            run(&unsupported);
            assert_eq!(choices::counts(&f.data), before);
        }
        let worker = run(&worker_args);
        assert_eq!(
            worker["model"],
            if seed {
                "m-b"
            } else {
                "vendor default (not told)"
            }
        );
        assert_eq!(worker["runtime_tier"], "verified");
        let new_id;
        let mut turn = [
            "session",
            "run",
            "--once",
            "--write",
            "--project",
            PROJECT,
            "--agent",
            worker["agentId"].as_str().unwrap(),
            "--run-id",
            worker["runId"].as_str().unwrap(),
        ];
        if seed && !peer && slug == "copilot" {
            let config = &copilot_config;
            fs::write(config, "{\"token\":\"signed-out\"}").unwrap();
            fs::set_permissions(config, fs::Permissions::from_mode(0o600)).unwrap();
            run(&turn);
            let row = reviewed_health(&run);
            assert_eq!(row["ready"], true, "{row}");
            assert_eq!(row["login_health"], "not_logged_in");
            assert!(row["login_hint"].is_string());
            fs::write(config, COPILOT_SIGNED_IN).unwrap();
            fs::set_permissions(config, fs::Permissions::from_mode(0o600)).unwrap();
            new_id = auth::new_turn(&run, &leader, &worker);
            turn[9] = &new_id;
        }
        run(&turn);
        let mut services = compose(&f.data);
        let store = services
            .state_inputs()
            .unwrap()
            .state
            .project_store(PROJECT)
            .unwrap();
        assert!(
            !store
                .list("reply-settlements", &|r| r.fields.get("reply")
                    == Some(&text(&format!("{slug}-acp"))))
                .unwrap()
                .is_empty()
        );
        close(&mut services);
        let agent = worker["agentId"].as_str().unwrap();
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
        run(&[
            "session",
            "run",
            "--once",
            "--write",
            "--context",
            "continue",
            "--project",
            PROJECT,
            "--agent",
            agent,
            "--run-id",
            next["runId"].as_str().unwrap(),
        ]);
        let mut services = compose(&f.data);
        let store = services
            .state_inputs()
            .unwrap()
            .state
            .project_store(PROJECT)
            .unwrap();
        assert!(
            !store
                .list("reply-settlements", &|r| r.fields.get("reply")
                    == Some(&text(&format!("{slug}-acp-resumed"))))
                .unwrap()
                .is_empty()
        );
        close(&mut services);
    }
    // The private seat takes the renewed file back into wefton's store once
    // (bound = 1 with expires_at = now + 3600), so the resumed turn reuses it
    // without renewing again; the person's home file is never created or touched.
    let held: Value = serde_json::from_str(&fs::read_to_string(&copilot_config).unwrap()).unwrap();
    assert_eq!(
        (
            held["authTokens"]["user1"]["token"].as_str(),
            held["bound"].as_u64()
        ),
        (Some("t"), Some(1))
    );
    assert!(!f.home.join(".copilot/config.json").exists());
    assert_eq!(reviewed_health(&run)["login_health"], "ok");
}

fn reviewed_health(run: &impl Fn(&[&str]) -> Value) -> Value {
    run(&["status"])["runtime_admissions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["runtime_id"] == "github.copilot")
        .unwrap()
        .clone()
}

#[test]
fn real_iso_local_labels_require_scoped_evidence() {
    local_labels("github.copilot");
    local_labels("openai.codex");
}

fn local_labels(id: &str) {
    let f = AddFixture::new();
    let repo = f.dir.join("repo");
    fs::create_dir(&repo).unwrap();
    seed_project_state(&f.data, &repo, deadlines::REVIEWED_MS);
    let bin = f.dir.join("local-cli");
    fs::write(&bin, b"local fixture").unwrap();
    let digest = digest_bytes(b"local fixture");
    let codex = id == "openai.codex";
    let version = if codex { "0.171.0" } else { "1.1.0" };
    let mut services = compose(&f.data);
    let state = &services.state_inputs().unwrap().state;
    let manifest = object([
        ("kind", text("AgentRuntimePlugin")),
        ("metadata", object([("id", text(id))])),
    ]);
    mark_ready(
        state.filesystem(),
        &ReadyRuntime {
            id,
            plugin_version: version,
            binary_path: bin.to_str().unwrap(),
            digest: &digest,
            actor: "human:tester",
            manifest: &manifest,
            tested_at: std::time::SystemTime::now(),
            data_dir_identity: f.data.to_str().unwrap(),
            schema_hash: Some(&"a".repeat(64)),
            source_path: None,
            outside_sandbox: true,
        },
    )
    .unwrap();
    let item = object([
        ("model", text("m-b")),
        ("cli", text(id)),
        ("cliId", text("m-b")),
        ("efforts", JsonValue::Array(vec![text("high")])),
    ]);
    put(
        state.store(),
        "model-policy",
        "policy",
        [("catalog", JsonValue::Array(vec![item]))],
    );
    close(&mut services);
    let mut entry = serde_json::json!({
        "runtime_id":id,"version":version,"os":"linux","arch":std::env::consts::ARCH,
        "data_dir_identity":f.data,"machine_id":fs::read_to_string("/etc/machine-id").unwrap().trim(),
        "admission":"user_confirmed","executable_sha256":digest,"helpers":[],
        "protocol_id":"github.copilot.acp.v1","contract_digest":"a".repeat(64),
        "actor":"human:tester","confirmed_warning":"accepted","admitted_at":"2026-01-01T00:00:00Z"
    });
    if codex {
        entry["admission"] = "local_verified".into();
        entry["protocol_id"] = "openai.codex.app-server.v2".into();
        entry["confirmed_warning"] = Value::Null;
        entry["vendor_evidence"] = serde_json::json!({
            "kind":"npm-registry-signature", "package":"@openai/codex",
            "npm_platform_version":format!("{version}-linux-x64"),
            "integrity":"sha512-test", "keyid":"test"
        });
    } else {
        // Copilot is a trust-policy runtime (npm-registry-signature), so a
        // bare user_confirmed record no longer resolves; the scoped-evidence
        // checks below pin the record shape, not the admission kind.
        entry["admission"] = "local_verified".into();
        entry["confirmed_warning"] = Value::Null;
        entry["vendor_evidence"] = serde_json::json!({
            "kind":"npm-registry-signature", "package":"@github/copilot-linux-x64",
            "npm_platform_version":version,
            "integrity":"sha512-test", "keyid":"test"
        });
    }
    let path = f.data.join("runtimes/local-admissions.json");
    let spawn = || {
        let mut cmd = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"));
        cmd.env_clear();
        cmd.env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0");
        if !codex {
            cmd.env("WEFTON_TEST_RUNTIME_LIST", "reviewed-acp");
        }
        cmd.env("HOME", &f.home)
            .env("PATH", "/usr/bin:/bin")
            .current_dir(&f.dir)
            .args([
                "agent",
                "spawn",
                "--project",
                PROJECT,
                "--name",
                "main",
                "--role",
                "leader",
                "--runtime",
                id,
                "--model",
                "m-b",
                "--effort",
                "high",
                "--task-title",
                "lead",
                "--actor",
                "human:tester",
                "--json",
                "--data-dir",
            ])
            .arg(&f.data);
        wefton_testkit::test_lang::pin_child_lang_after_clear(&mut cmd);
        super::super::harness::ext::run_command_timeout(
            &mut cmd,
            deadlines::outer(deadlines::REVIEWED_MS),
        )
        .unwrap()
    };
    fs::write(&path, "malformed").unwrap();
    let o = spawn();
    assert!(!o.status.success(), "{o:?}");
    for (field, value) in [
        ("arch", "arm64"),
        ("os", "windows"),
        ("data_dir_identity", "/other"),
        ("machine_id", "other"),
    ] {
        let mut foreign = entry.clone();
        foreign[field] = value.into();
        fs::write(&path, serde_json::json!([foreign]).to_string()).unwrap();
        let o = spawn();
        assert!(
            !o.status.success()
                && String::from_utf8_lossy(&o.stderr).contains("selected_launch_unverified"),
            "{o:?}"
        );
    }
    fs::write(&path, serde_json::json!([entry]).to_string()).unwrap();
    fs::write(&bin, b"local fixture changed").unwrap();
    let bad = spawn();
    assert!(
        !bad.status.success()
            && String::from_utf8_lossy(&bad.stderr).contains("runtime_binary_changed"),
        "{bad:?}"
    );
    fs::write(&bin, b"local fixture").unwrap();
    let o = spawn();
    assert!(o.status.success(), "{o:?}");
    let result: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(result["runtime_admission"], entry["admission"]);
}

//! One table test, one row per vendor alone (Codex, Muse,
//! agy, Grok, Copilot, pi with an API key), through the installed `wefton`
//! program in the words `wefton guide` prints: setup, project open, refusal +
//! pasted leader seat, leader acquire, task create, worker spawn + ask,
//! `runner start`, report, refusal + pasted reviewer seat (same vendor, other
//! model), review assign, verdict, review verify, refusal + pasted promote,
//! task close, merged file on `main`, `runner stop`.
#![cfg(all(target_os = "linux", feature = "test-runtime"))]

mod otherday;
mod support;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use serde_json::json;
use support::{
    Env, StubServer, VendorRow, assert_audit_holds_ids, build_standin_bytes, extract_cmd, git_cmd,
    id_in, paste, paste_lang, paste_mode, promote_with_renew, seed_two_models, sha256_hex,
    signed_list_for,
};
use wefton_contracts::runtime_list::document::{EvidenceKind, HelperEntry};
use wefton_contracts::runtime_roles::RuntimeRoleTable;

const API_KEY: &str = "made-up-onevendor2-pi-key-0123456789";

const VENDORS: &[VendorRow] = &[
    VendorRow {
        label: "Codex",
        runtime: "openai.codex",
        cli: "codex",
        protocol: "openai.codex.app-server.v2",
        version: "0.171.0",
        worker_model: "gpt 6.1 terra",
        reviewer_model: "gpt 6 luna",
        efforts: &["low", "medium", "high"],
        effort_flag: Some("high"),
        login_rel: Some(".codex/auth.json"),
        login_body: "{}",
        evidence_kind: EvidenceKind::NpmRegistrySignature,
        manifest_url: None,
        role_substitutes: &[],
    },
    VendorRow {
        label: "Muse",
        runtime: "meta.muse",
        cli: "muse",
        protocol: "meta.muse.one-shot.v1",
        version: "1.4.28-R10562.1",
        worker_model: "muse-spark-1.3",
        reviewer_model: "muse-wonder-1.0",
        efforts: &["high"],
        effort_flag: Some("high"),
        login_rel: Some(".local/share/wefton/sign-ins/meta.muse/muse/auth.json"),
        login_body: "{}",
        evidence_kind: EvidenceKind::MetaManifestSha256,
        manifest_url: Some(
            "https://lookaside.facebook.com/lookaside/muse/download/?channel=muse&version=1.4.28&file=manifest.json",
        ),
        role_substitutes: &[
            ("leader", "runtime-less leader seat"),
            ("researcher", "unused in flow"),
        ],
    },
    VendorRow {
        label: "agy",
        runtime: "google.agy",
        cli: "antigravity",
        protocol: "google.agy.print.v1",
        version: "1.5.30",
        worker_model: "gemini-4-neon",
        reviewer_model: "gemini-4-carbon",
        efforts: &["high"],
        effort_flag: Some("high"),
        login_rel: Some(".gemini/antigravity-cli/antigravity-oauth-token-unified"),
        login_body: "{}",
        evidence_kind: EvidenceKind::None,
        manifest_url: None,
        role_substitutes: &[
            ("leader", "runtime-less leader seat"),
            ("dispatcher", "leader passes --tier directly"),
            ("researcher", "unused in flow"),
            ("integrator", "unused in flow"),
        ],
    },
    VendorRow {
        label: "Grok",
        runtime: "xai.grok",
        cli: "grok",
        protocol: "xai.grok.acp.v1",
        version: "2.0.21",
        worker_model: "grok-4",
        reviewer_model: "grok-3",
        efforts: &[],
        effort_flag: None,
        login_rel: Some(".grok/auth.json"),
        login_body: "{}",
        evidence_kind: EvidenceKind::None,
        manifest_url: None,
        role_substitutes: &[("leader", "runtime-less leader seat")],
    },
    VendorRow {
        label: "Copilot",
        runtime: "github.copilot",
        cli: "copilot",
        protocol: "github.copilot.acp.v1",
        version: "1.0.127",
        worker_model: "gpt-6.1",
        reviewer_model: "gpt-6",
        efforts: &["minimal", "low", "medium", "high", "xhigh"],
        effort_flag: Some("high"),
        login_rel: Some(".copilot/config.json"),
        login_body: "{\"token\":\"t\"}",
        evidence_kind: EvidenceKind::None,
        manifest_url: None,
        role_substitutes: &[],
    },
    VendorRow {
        label: "pi",
        runtime: "pi.pi",
        cli: "pi",
        protocol: "pi.pi.one-shot.v1",
        version: "1.10.0",
        worker_model: "gpt-6-pi",
        reviewer_model: "gpt-6-review",
        efforts: &[],
        effort_flag: None,
        login_rel: None,
        login_body: "",
        evidence_kind: EvidenceKind::None,
        manifest_url: None,
        role_substitutes: &[
            ("leader", "runtime-less leader seat"),
            ("dispatcher", "leader passes --tier directly"),
            ("researcher", "unused in flow"),
            ("integrator", "unused in flow"),
        ],
    },
];

fn verify_guide_prints_workflow() {
    let mut cmd = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"));
    cmd.arg("guide").env_clear().env("WEFTON_LANG", "en");
    wefton_testkit::test_lang::pin_child_lang_after_clear(&mut cmd);
    let out = cmd.output().unwrap();
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    for needle in [
        "wefton setup",
        "wefton project open",
        "wefton agent spawn --name <you> --role leader --seat",
        "wefton leader acquire",
        "wefton task create --brief-file",
        "wefton agent ask",
        "wefton runner status",
        "wefton wait",
        "wefton review assign",
        "wefton review verify",
        "wefton review promote",
        "wefton task close",
        "may a vendor review its own work",
        "wefton settings set review.diversity prefer",
        "Use the returned `agentId` as `<agent-id>`",
        "--agent <agent-id> --project <id> --actor agent:<agent-id> --ttl 900",
        "--task <task-id> --project <id> --actor agent:<agent-id>",
    ] {
        assert!(text.contains(needle), "guide missing `{needle}`:\n{text}");
    }
}

fn plant_binary_and_helpers(
    data: &std::path::Path,
    row: &VendorRow,
    bin_bytes: Vec<u8>,
) -> (std::path::PathBuf, String, String, Vec<HelperEntry>) {
    let bin_sha = sha256_hex(&bin_bytes);
    let mut helpers = Vec::new();
    let (bin_dir, relpath) = if row.runtime == "openai.codex" {
        let pkg = data.join("codex-pkg");
        for (name, relpath, gates) in [
            ("codex-code-mode-host", "bin/codex-code-mode-host", true),
            ("bwrap", "codex-resources/bwrap", true),
            ("rg", "codex-path/rg", false),
        ] {
            let helper = pkg.join(relpath);
            fs::create_dir_all(helper.parent().unwrap()).unwrap();
            let body = b"#!/bin/sh\nexit 0\n";
            wefton_testkit::exec_fixture::write_executable(&helper, body, 0o700).unwrap();
            helpers.push(HelperEntry {
                name: name.into(),
                relpath: relpath.into(),
                sha256: sha256_hex(body),
                gates_nested_sandbox_off: gates,
            });
        }
        (pkg.join("bin"), "bin/codex".to_owned())
    } else if row.runtime == "pi.pi" {
        let install = data.join("runtimes/fetched/pi.pi").join(format!(
            "{}-{}-{}",
            row.version,
            std::env::consts::OS,
            std::env::consts::ARCH
        ));
        let dir = install.join("pi");
        fs::create_dir_all(&dir).unwrap();
        let pkg_bytes = br#"{"name":"pi","version":"1.10.0"}"#;
        fs::write(dir.join("package.json"), pkg_bytes).unwrap();
        helpers.push(HelperEntry {
            name: "package.json".into(),
            relpath: "pi/package.json".into(),
            sha256: sha256_hex(pkg_bytes),
            gates_nested_sandbox_off: false,
        });
        let bin = dir.join(row.cli);
        wefton_testkit::exec_fixture::write_executable(&bin, &bin_bytes, 0o700).unwrap();
        let digest =
            wefton_host_state::release_tree::release_tree_digest(&install, Duration::from_secs(60))
                .unwrap();
        fs::write(
            install.join("fetch-receipt.json"),
            json!({
                "runtime_id": "pi.pi",
                "version": row.version,
                "sri": "sha512-test",
                "executable": "pi/pi",
                "os": std::env::consts::OS,
                "arch": std::env::consts::ARCH,
                "payload_sha256": digest,
            })
            .to_string(),
        )
        .unwrap();
        return (bin, bin_sha, "pi/pi".to_owned(), helpers);
    } else {
        (data.join("bin"), row.cli.to_owned())
    };
    fs::create_dir_all(&bin_dir).unwrap();
    let bin = bin_dir.join(row.cli);
    wefton_testkit::exec_fixture::write_executable(&bin, &bin_bytes, 0o700).unwrap();
    (bin, bin_sha, relpath, helpers)
}

/// Serialize a hold panel with the volatile last-reading age blanked, in
/// both languages, so restarts compare everything but the clock.
fn without_reading_age(panel: &serde_json::Value) -> String {
    let mut text = serde_json::to_string(panel).unwrap();
    for (prefix, suffix) in [("last reading ", "s ago"), ("上次讀取 ", " 秒前")] {
        let mut at = 0;
        while let Some(found) = text[at..].find(prefix) {
            let digits = at + found + prefix.len();
            let end = text[digits..]
                .find(|c: char| !c.is_ascii_digit())
                .map(|n| digits + n)
                .unwrap_or(text.len());
            if text[end..].starts_with(suffix) {
                text.replace_range(digits..end, "N");
                at = digits + 1;
            } else {
                at = digits;
            }
        }
    }
    text
}

#[test]
fn hold_age_normalization_handles_multiple_digits_and_unicode() {
    let panel = serde_json::json!("last reading 12s ago / 上次讀取 123 秒前。 other 42");
    assert_eq!(
        without_reading_age(&panel),
        serde_json::to_string(&serde_json::json!(
            "last reading Ns ago / 上次讀取 N 秒前。 other 42"
        ))
        .unwrap()
    );
}

fn run_vendor_row(row: &VendorRow, quota_case: Option<&str>) {
    let table = RuntimeRoleTable::shipped();
    for &(missing, _sub) in row.role_substitutes {
        assert!(
            !table.allows(row.runtime, "linux", missing, "read")
                && !table.allows(row.runtime, "linux", missing, "write"),
            "{}: role {missing} is now allowed; update table",
            row.label
        );
    }

    let folders = [(); 3].map(|()| wefton_testkit::ForceTempDir::new().unwrap());
    let [data, home, repo] = folders.each_ref().map(|f| f.path().canonicalize().unwrap());
    fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(repo.join("README.md"), "seed\n").unwrap();
    let check_sh = repo.join("check.sh");
    fs::write(&check_sh, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&check_sh, fs::Permissions::from_mode(0o755)).unwrap();
    git_cmd(&repo, &["init", "-q", "-b", "main"]);
    git_cmd(&repo, &["add", "-A"]);
    git_cmd(
        &repo,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "commit",
            "-qm",
            "seed",
        ],
    );

    let (bin, bin_sha, relpath, helpers) =
        plant_binary_and_helpers(&data, row, build_standin_bytes(row.cli));
    let list_path = data.join("list.json");
    fs::write(&list_path, signed_list_for(row, &bin_sha, relpath, helpers)).unwrap();
    if let Some(rel) = row.login_rel {
        // The person's file stays a decoy; wefton's own store is what counts.
        let decoy = home.join(rel);
        fs::create_dir_all(decoy.parent().unwrap()).unwrap();
        fs::write(&decoy, row.login_body).unwrap();
        fs::set_permissions(&decoy, fs::Permissions::from_mode(0o600)).unwrap();
        let own_rel: &str = match row.runtime {
            "openai.codex" => "openai.codex/auth.json",
            "meta.muse" => "meta.muse/muse/auth.json",
            "google.agy" => "google.agy/antigravity-oauth-token-unified",
            "xai.grok" => "xai.grok/auth.json",
            "github.copilot" => "github.copilot/config.json",
            other => panic!("no own-store tail for {other}"),
        };
        let logins = data.join("logins");
        let login = logins.join(own_rel);
        fs::create_dir_all(login.parent().unwrap()).unwrap();
        let mut cur = login.parent().unwrap().to_path_buf();
        while cur != data {
            fs::set_permissions(&cur, fs::Permissions::from_mode(0o700)).unwrap();
            assert!(cur.pop(), "own-store path escapes the data dir");
        }
        fs::write(&login, row.login_body).unwrap();
        fs::set_permissions(&login, fs::Permissions::from_mode(0o600)).unwrap();
    }
    let answers = data.join("answers.json");
    let login_runtimes = if row.runtime == "pi.pi" {
        json!([])
    } else {
        json!([row.runtime])
    };
    fs::write(
        &answers,
        json!({
            "useDefaults": true,
            "runtime": row.runtime,
            "allowApiKeyModels": if row.runtime == "pi.pi" { "on" } else { "off" },
            "environmentReady": true,
            "loginRuntimes": login_runtimes,
        })
        .to_string(),
    )
    .unwrap();

    let mut env = Env {
        _folders: folders,
        data: data.clone(),
        home,
        repo: repo.clone(),
        list_path: list_path.clone(),
        project: String::new(),
        lead_id: String::new(),
        has_keys: false,
    };

    // pi.pi runs on a stored API route rather than a vendor login file:
    // `wefton setup` tells the user to run `wefton api-route set` first.
    let _pi = if row.runtime == "pi.pi" {
        let stub = StubServer::start();
        let keys = crate::harness::keyring_guard::TestKeys::of(&data);
        env.has_keys = true;
        let (ok, out, err) = env.cmd_with_stdin(
            &[
                "api-route",
                "set",
                "--provider",
                "gpt-6-pi",
                "--model",
                "m-work",
                "--base-url",
                &stub.url,
                "--actor",
                "human:test",
            ],
            Some(&format!("{API_KEY}\n")),
        );
        assert!(ok, "[pi] api-route set failed: {out}\n{err}");
        Some((stub, keys))
    } else {
        None
    };

    // 1. Setup
    let (setup_ok, setup_out, setup_err) = env.cmd(&[
        "setup",
        "--defaults",
        "--no-project",
        "--machine",
        "--confirm",
        "--answers-file",
        answers.to_str().unwrap(),
        "--runtime",
        row.runtime,
        "--runtime-binary",
        bin.to_str().unwrap(),
        "--runtime-list-file",
        list_path.to_str().unwrap(),
        "--actor",
        "human:test",
    ]);
    assert!(
        setup_ok,
        "[{}] setup failed:\nstdout={setup_out}\nstderr={setup_err}",
        row.label
    );
    // One vendor is signed in: the finished setup names the vendor
    // question and the command that answers it.
    for needle in [
        "oneVendorNoticeEn",
        "may a vendor review its own work",
        "wefton settings set review.diversity prefer",
    ] {
        assert!(
            setup_out.contains(needle),
            "[{}] setup names no vendor question:\n{setup_out}",
            row.label
        );
    }

    // pi.pi reads its routes dynamically from PiRouteModels::spawn_model_policy:
    // keep only the single `local` route until after the pasted reviewer spawn
    // so `dispatch_model_ambiguous` does not refuse the pasted command.
    if row.runtime != "pi.pi" {
        seed_two_models(&env, row);
    }

    // 2. Project open
    let checks = data.join("checks.json");
    fs::write(&checks, r#"{"ok":{"argv":["sh","./check.sh"]}}"#).unwrap();
    let opened = env.ok(
        row.label,
        &[
            "project",
            "open",
            "--name",
            "demo",
            "--repo",
            repo.to_str().unwrap(),
            "--sandbox-checks",
            checks.to_str().unwrap(),
            "--actor",
            "human:test",
        ],
    );
    env.project = id_in(&opened, "proj_");
    let project = env.project.clone();

    // 3. Refusal + paste #1: leader acquire -> paste spawn command
    let (acq_ok, _, acq_err) = env.cmd(&[
        "leader",
        "acquire",
        "--project",
        &project,
        "--actor",
        "human:test",
    ]);
    assert!(!acq_ok, "[{}] acquire without seat must refuse", row.label);
    let lead_cmd =
        extract_cmd(&acq_err, "wefton agent spawn --name <name>").replace("<name>", "lead");
    let lead_out = paste(&env, row.label, &lead_cmd);
    env.lead_id = id_in(&lead_out, "agent_");
    let actor = format!("agent:{}", env.lead_id);

    // 4. Leader acquire
    env.ok(
        row.label,
        &[
            "leader",
            "acquire",
            "--agent",
            &env.lead_id,
            "--project",
            &project,
            "--actor",
            &actor,
        ],
    );

    // 5. Task with brief
    let brief = data.join("brief.md");
    fs::write(
        &brief,
        format!(
            "TIER: T2\nGOAL: Deliver deliverable_{}.txt. {}\nENTRIES: deliverable_{}.txt\nCHECKS: file committed.\nLIMITS: single file.\nREPORT: commit id.\n",
            row.cli, quota_case.unwrap_or(""), row.cli
        ),
    )
    .unwrap();
    let task_out = env.ok(
        row.label,
        &[
            "task",
            "create",
            "--brief-file",
            brief.to_str().unwrap(),
            "--tier",
            "T2",
            "--project",
            &project,
            "--actor",
            &actor,
        ],
    );
    let task = id_in(&task_out, "task_");

    // 6. Worker spawn + ask
    let mut spawn_worker = vec![
        "agent",
        "spawn",
        "--name",
        "w1",
        "--task-title",
        "deliver file",
        "--model",
        row.worker_model,
        "--project",
        &project,
        "--actor",
        &actor,
    ];
    if let Some(effort) = row.effort_flag {
        spawn_worker.extend(["--effort", effort]);
    }
    let worker_out = env.ok(row.label, &spawn_worker);
    let worker = id_in(&worker_out, "agent_");
    env.ok(
        row.label,
        &[
            "agent",
            "ask",
            "--agent",
            &worker,
            "--task",
            &task,
            "--tier",
            "T2",
            "--project",
            &project,
            "--actor",
            &actor,
        ],
    );

    // 7. runner start
    env.ok(
        row.label,
        &[
            "project",
            "limits",
            "set",
            "review.start_retry_s=1",
            "--project",
            &project,
            "--actor",
            &actor,
        ],
    );
    if let Some(case) = quota_case {
        let (panel, notice, plan_words) = ("quota_holds", "QUOTA_WAIT", "quota exhausted, reset");
        let run_once = || {
            env.ok(
                row.label,
                &[
                    "runner",
                    "run",
                    "--once",
                    "--project",
                    &project,
                    "--actor",
                    &actor,
                ],
            )
        };
        let deadline = Instant::now() + Duration::from_secs(40);
        let read_status = || -> serde_json::Value {
            serde_json::from_str(&env.ok(
                row.label,
                &[
                    "runner",
                    "status",
                    "--project",
                    &project,
                    "--actor",
                    &actor,
                    "--json",
                ],
            ))
            .unwrap()
        };
        let held = |status: &serde_json::Value| {
            status[panel]
                .as_array()
                .unwrap()
                .iter()
                .any(|hold| hold["pool"] == row.runtime && hold["next_eligible_ms"].is_u64())
        };
        let before = loop {
            let pass = run_once();
            let status = read_status();
            if held(&status) {
                break status[panel].clone();
            }
            assert!(
                Instant::now() < deadline,
                "{case}: no dated {panel} after an installed runner pass: {pass}\n{status}\n{}",
                env.picture()
            );
            std::thread::sleep(Duration::from_millis(200));
        };
        run_once();
        let after = read_status();
        assert!(held(&after), "{case}: {after}");
        // The hold note names the last reading's age, which a fresh read
        // between the two passes renews. Compare everything but that age.
        assert_eq!(
            without_reading_age(&after[panel]),
            without_reading_age(&before),
            "{case}: restart changed the hold"
        );
        assert_eq!(
            env.picture()
                .matches(&format!("String(\"{notice}\")"))
                .count(),
            1,
            "{case}: the leader should see one {notice} notice"
        );
        let plan = env.ok(
            row.label,
            &[
                "dispatch",
                "plan",
                "--project",
                &project,
                "--actor",
                &actor,
                "--task",
                &task,
                "--tier",
                "T2",
            ],
        );
        assert!(
            plan.contains(plan_words),
            "{case}: held project must name its reset or retry: {plan}"
        );
        if case.contains("COPILOT") {
            let end = before
                .as_array()
                .unwrap()
                .iter()
                .find(|hold| hold["pool"] == row.runtime)
                .unwrap()["next_eligible_ms"]
                .as_u64()
                .unwrap();
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis() as u64;
            assert!(
                end > now + 3_300_000 && end <= now + 3_600_000,
                "Copilot must use the request's 1h log retry, not a 5m provisional hold: {before}"
            );
        }
        return;
    }
    env.ok(
        row.label,
        &[
            "runner",
            "start",
            "--project",
            &project,
            "--actor",
            &actor,
            "--interval",
            "0.5",
            "--daemon",
        ],
    );

    // 8. Wait for worker report: the deadline extends while the run
    // leaves events (runs, messages, task writes), so a loaded machine
    // passes and only a run with no event at all fails.
    env.wait_until(row.label, "worker report", || {
        let (state, updated, runs, messages) = env.report_snapshot(&task);
        (
            state.as_deref() == Some("REPORTED"),
            format!("{state:?}|{updated:?}|{runs}|{messages}"),
        )
    });

    // 9. The vendor question comes before the seat: review assign
    // without reviewer seat waits, naming the question (not a silent
    // fallback). The leader answers through the pasted command; the
    // next ask names the seat command, which makes the reviewer.
    let assign_args = [
        "review",
        "assign",
        "--task",
        &task,
        "--project",
        &project,
        "--actor",
        &actor,
    ];
    let (wait_ok, _, wait_err) = env.cmd(&assign_args);
    assert!(
        !wait_ok,
        "[{}] unanswered review must wait, not fall back",
        row.label
    );
    for needle in [
        "may a vendor review its own work",
        "wefton settings set review.diversity prefer",
        "wefton login",
        "not independent",
    ] {
        assert!(
            wait_err.contains(needle),
            "[{}] wait names no question:\n{wait_err}",
            row.label
        );
    }
    let allow = extract_cmd(&wait_err, "wefton settings set review.diversity prefer");
    paste(&env, row.label, &allow);
    let (seat_ok, _, seat_err) = env.cmd(&assign_args);
    assert!(
        seat_ok && !seat_err.contains("error:"),
        "[{}] assign without reviewer seat must wait for the seat",
        row.label
    );
    let rev_cmd = extract_cmd(&seat_err, "wefton agent spawn ");
    assert!(
        rev_cmd.contains("--name reviewer") && rev_cmd.contains("--role reviewer"),
        "[{}] seat command names no reviewer seat:\n{seat_err}",
        row.label
    );
    // Choose the fixture's second model before
    // a running reviewer can take the first request. Pi's second route
    // is created only after the seat exists.
    let reviewer_effort = if row.efforts.contains(&"xhigh") {
        Some("xhigh")
    } else {
        row.effort_flag
    };
    let rev_out = if row.runtime == "pi.pi" {
        assert!(rev_cmd.contains("--model gpt-6-pi "), "{rev_cmd}");
        paste(&env, row.label, &rev_cmd)
    } else {
        let mut args: Vec<_> = rev_cmd.split_whitespace().skip(1).collect();
        // A multi-vendor runtime pins the model that identified its maker.
        // Select the second model of that maker without duplicating the flag.
        if let Some(i) = args.iter().position(|arg| *arg == "--model") {
            assert_eq!(args[i + 1], row.worker_model);
            args[i + 1] = row.reviewer_model;
        } else {
            args.extend(["--model", row.reviewer_model]);
        }
        if let Some(effort) = reviewer_effort {
            args.extend(["--effort", effort]);
        }
        env.ok(row.label, &args)
    };
    let reviewer = id_in(&rev_out, "agent_");
    if row.runtime == "pi.pi" {
        env.ok(
            "pi route-add",
            &[
                "api-route",
                "route-add",
                "--route",
                "gpt-6-review",
                "--provider",
                "gpt-6-pi",
                "--model",
                "m-review",
                "--actor",
                "human:test",
            ],
        );
    }
    let mut set_model = vec![
        "agent",
        "set-model",
        &reviewer,
        "--model",
        row.reviewer_model,
        "--project",
        &project,
        "--actor",
        &actor,
    ];
    if let Some(effort) = reviewer_effort {
        set_model.extend(["--effort", effort]);
    }
    env.ok(row.label, &set_model);

    // 10. Review assign with the seat and the answer: the review
    // proceeds same-vendor (other model) and says so, nowhere
    // cross-vendor.
    let (assign_ok, assign_out, assign_err) = env.cmd(&assign_args);
    assert!(
        assign_ok
            && !assign_err.contains("has no effort set")
            && !assign_err.contains("the reviewer'"),
        "[{}] assign after the answer failed:\nstdout={assign_out}\nstderr={assign_err}",
        row.label
    );
    assert!(
        assign_err.contains("same vendor") || assign_out.contains("same vendor"),
        "[{}] review says no same vendor:\nstdout={assign_out}\nstderr={assign_err}",
        row.label
    );
    assert!(
        !assign_out.contains("cross-vendor") && !assign_err.contains("cross-vendor"),
        "[{}] same-vendor review claims cross-vendor:\nstdout={assign_out}\nstderr={assign_err}",
        row.label
    );
    env.wait_until(row.label, "review verdict", || {
        let (pass, records, updated) = env.verdict_snapshot(&task);
        (pass, format!("{records}|{updated:?}"))
    });

    // 11. Verify: the verdict says same vendor too.
    let (ver_ok, ver_out, ver_err) = env.cmd(&[
        "review",
        "verify",
        "--task",
        &task,
        "--project",
        &project,
        "--actor",
        &actor,
    ]);
    assert!(
        ver_ok,
        "[{}] verify failed:\nstdout={ver_out}\nstderr={ver_err}",
        row.label
    );
    assert!(
        ver_out.contains("same_vendor") || ver_err.contains("same vendor"),
        "[{}] verdict says no same vendor:\nstdout={ver_out}\nstderr={ver_err}",
        row.label
    );
    assert!(
        !ver_out.contains("cross-vendor") && !ver_err.contains("cross-vendor"),
        "[{}] same-vendor verdict claims cross-vendor:\nstdout={ver_out}\nstderr={ver_err}",
        row.label
    );

    // 12. Paste the refused close's promotion command, then finish the task.
    let close_args = [
        "task",
        "close",
        &task,
        "--project",
        &project,
        "--actor",
        &actor,
    ];
    let (mut ok, _, mut error) = env.cmd(&close_args);
    if !ok && error.contains("wefton leader renew") {
        paste(&env, row.label, &extract_cmd(&error, "wefton leader renew"));
        (ok, _, error) = env.cmd(&close_args);
    }
    if !ok && error.contains("queued or unsettled review") {
        let command = extract_cmd(&error, "wefton task close");
        assert!(command.contains("--force"), "{command}");
        (ok, _, error) = env.cmd(&command.split_whitespace().skip(1).collect::<Vec<_>>());
    }
    assert!(
        !ok && error.contains("task_close_unmerged"),
        "[{}] {error}",
        row.label
    );
    // The report carries whose vendor reviewed.
    let show_out = env.ok(
        row.label,
        &[
            "task",
            "show",
            &task,
            "--project",
            &project,
            "--actor",
            &actor,
        ],
    );
    assert!(
        show_out.contains("same_vendor"),
        "[{}] report says no same vendor:\n{show_out}",
        row.label
    );
    let promote_cmd = extract_cmd(&error, "wefton review promote");
    // The leader lease is short (`wefton guide`); if it expired during the
    // worker/review wait, paste the refusal's verbatim `leader renew`
    // command first, then re-run the promote command.
    let parts: Vec<&str> = promote_cmd.split_whitespace().collect();
    assert_eq!(parts.first().copied(), Some("wefton"), "{promote_cmd}");
    let (prom_ok, prom_out, prom_err) = env.cmd(&parts[1..]);
    if !prom_ok && prom_err.contains("wefton leader renew") {
        let renew = extract_cmd(&prom_err, "wefton leader renew");
        paste(&env, row.label, &renew);
        paste(&env, row.label, &promote_cmd);
    } else {
        assert!(
            prom_ok,
            "[{}] {promote_cmd} failed:\nstdout={prom_out}\nstderr={prom_err}",
            row.label
        );
    }

    let closed = env.ok(row.label, &close_args);
    assert!(closed.contains("merged=true"), "{closed}");

    // 13. Check deliverable merged onto main
    let merged = repo.join(format!("deliverable_{}.txt", row.cli));
    assert!(
        merged.is_file(),
        "[{}] missing {}",
        row.label,
        merged.display()
    );
    if let Some((stub, _)) = &_pi {
        assert!(
            stub.hits.load(Ordering::SeqCst) >= 2,
            "[pi] relay never hit stub"
        );
    }

    // 14. Stop runner (retry briefly if the daemon takes a moment to exit under load)
    let mut stop_err = String::new();
    let mut stopped = false;
    for _ in 0..5 {
        let (ok, _, err) = env.cmd(&["runner", "stop", "--project", &project, "--actor", &actor]);
        if ok {
            stopped = true;
            break;
        }
        stop_err = err;
        std::thread::sleep(Duration::from_millis(500));
    }
    assert!(stopped, "[{}] runner stop failed: {stop_err}", row.label);
}

#[test]
fn real_iso_livefind4_muse_reviewer_has_write_tools() {
    run_vendor_row(&VENDORS[1], None);
}

#[test]
fn real_iso_livefind4_pi_reviewer_has_write_tools() {
    run_vendor_row(&VENDORS[5], None);
}

#[test]
fn real_iso_onevendor2_every_vendor_alone_first_command_to_merged_work() {
    verify_guide_prints_workflow();
    // Each vendor has its own home, data and repository. Reserve both
    // slots in nextest and finish every row, including the runner stop.
    for pair in VENDORS.chunks(2) {
        std::thread::scope(|workers| {
            for row in pair {
                workers.spawn(move || run_vendor_row(row, None));
            }
        });
    }
}

#[test]
fn real_iso_quotahold2_copilot_events_reach_the_runner() {
    eprintln!("QUOTAHOLD2 real binary {}", env!("CARGO_BIN_EXE_wefton"));
    let row = VENDORS
        .iter()
        .find(|row| row.runtime == "github.copilot")
        .unwrap();
    run_vendor_row(row, Some("QUOTAHOLD2_COPILOT_EVENT"));
}

#[test]
fn real_iso_quotahold2_grok_rpc_reaches_the_runner() {
    eprintln!("QUOTAHOLD2 real binary {}", env!("CARGO_BIN_EXE_wefton"));
    let row = VENDORS
        .iter()
        .find(|row| row.runtime == "xai.grok")
        .unwrap();
    run_vendor_row(row, Some("QUOTAHOLD2_GROK_RPC"));
}

#[test]
fn real_iso_quotahold2_agy_individual_quota_reaches_the_runner() {
    eprintln!("QUOTAHOLD2 real binary {}", env!("CARGO_BIN_EXE_wefton"));
    let row = VENDORS
        .iter()
        .find(|row| row.runtime == "google.agy")
        .unwrap();
    run_vendor_row(row, Some("QUOTAHOLD2_AGY_INDIVIDUAL"));
}

// Walk the guide using ids and the seat-name shortcut
// through the installed program from an empty home,
// once in English and once with WEFTON_LANG=zh-TW. One vendor row (Muse)
// keeps it to a single E2E; the id-spelled flow for every vendor is
// run_vendor_row above. Deliberate deviations from the printed lines,
// each with its reason:
// - setup carries the row's flags (bare `wefton setup` discovery is
//   proven by firstsetup_acceptance; this walk needs the pinned vendor).
// - the task tier is T2: T1 is sampled and might skip review, while the
//   walk must reach the accept line.
// - spawn pins --model/--effort: the fixture seeds two models, so the
//   default would be ambiguous.
// - `wait` uses --timeout 30: the printed 540 would stall the suite when
//   no event is queued (the manual walk types 540; wait returns early
//   on events).
// - `project limits set review.start_retry_s=1` hurries retries; it is
//   not a guide line.
/// The guide's one `--actor` form (the `agent_...`
/// id `spawn` or `acquire` printed) walks bound and unbound alike; a
/// seat name stays a convenience for an unbound person.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum WalkMode {
    /// Unbound, `--actor agent:<name>`: the seat-name convenience.
    Name,
    /// Unbound, `--actor agent:<id>`: the guide form, unbound.
    Id,
    /// Bound (`WEFTON_AGENT_ID`), `--actor agent:<id>`: the guide form
    /// under the leader's normal binding.
    Bound,
}

fn run_walk_row(row: &VendorRow, lang: &str, mode: WalkMode) {
    let label = format!("walk-{}-{lang}-{mode:?}", row.label);
    let label = label.as_str();
    let folders = [(); 3].map(|()| wefton_testkit::ForceTempDir::new().unwrap());
    let [data, home, repo] = folders.each_ref().map(|f| f.path().canonicalize().unwrap());
    fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(repo.join("README.md"), "seed\n").unwrap();
    let check_sh = repo.join("check.sh");
    fs::write(&check_sh, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&check_sh, fs::Permissions::from_mode(0o755)).unwrap();
    git_cmd(&repo, &["init", "-q", "-b", "main"]);
    git_cmd(&repo, &["add", "-A"]);
    git_cmd(
        &repo,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "commit",
            "-qm",
            "seed",
        ],
    );
    let (bin, bin_sha, relpath, helpers) =
        plant_binary_and_helpers(&data, row, build_standin_bytes(row.cli));
    let list_path = data.join("list.json");
    fs::write(&list_path, signed_list_for(row, &bin_sha, relpath, helpers)).unwrap();
    if row.login_rel.is_some() {
        wefton_isolation_backends::login_holder::ensure_private_dir(&data, row.runtime).unwrap();
        let login =
            wefton_execution_ports::person_login::wefton_login_primary_file(row.runtime, &data)
                .unwrap();
        fs::write(&login, row.login_body).unwrap();
        fs::set_permissions(&login, fs::Permissions::from_mode(0o600)).unwrap();
    }
    let answers = data.join("answers.json");
    fs::write(
        &answers,
        json!({
            "useDefaults": true,
            "runtime": row.runtime,
            "environmentReady": true,
            "loginRuntimes": [row.runtime],
        })
        .to_string(),
    )
    .unwrap();
    let mut env = Env {
        _folders: folders,
        data: data.clone(),
        home,
        repo: repo.clone(),
        list_path: list_path.clone(),
        project: String::new(),
        lead_id: String::new(),
        has_keys: false,
    };

    // Guide 1+2: setup, then status shows no project yet.
    let (setup_ok, setup_out, setup_err) = env.cmd_lang(
        lang,
        &[
            "setup",
            "--defaults",
            "--no-project",
            "--machine",
            "--confirm",
            "--answers-file",
            answers.to_str().unwrap(),
            "--runtime",
            row.runtime,
            "--runtime-binary",
            bin.to_str().unwrap(),
            "--runtime-list-file",
            list_path.to_str().unwrap(),
            "--actor",
            "human:test",
        ],
    );
    assert!(
        setup_ok,
        "[{label}] setup failed:\nstdout={setup_out}\nstderr={setup_err}"
    );
    for needle in [
        "oneVendorNoticeEn",
        "may a vendor review its own work",
        "wefton settings set review.diversity prefer",
    ] {
        assert!(
            setup_out.contains(needle),
            "[{label}] setup names no vendor question:\n{setup_out}"
        );
    }
    seed_two_models(&env, row);
    env.ok_lang(label, lang, &["status"]);

    // Guide 2: the person opens the project; status then shows its id.
    let checks = data.join("checks.json");
    fs::write(&checks, r#"{"ok":{"argv":["sh","./check.sh"]}}"#).unwrap();
    let opened = env.ok_lang(
        label,
        lang,
        &[
            "project",
            "open",
            "--name",
            "demo",
            "--repo",
            repo.to_str().unwrap(),
            "--sandbox-checks",
            checks.to_str().unwrap(),
            "--actor",
            "human:test",
        ],
    );
    env.project = id_in(&opened, "proj_");
    let project = env.project.clone();
    let shown = env.ok_lang(label, lang, &["status"]);
    assert!(
        shown.contains(&project),
        "[{label}] status shows no project id:\n{shown}"
    );

    // Guide 3+4: the person seats the leader; the lead takes over by name.
    let (acq_ok, _, acq_err) = env.cmd_lang(
        lang,
        &[
            "leader",
            "acquire",
            "--project",
            &project,
            "--actor",
            "human:test",
        ],
    );
    assert!(!acq_ok, "[{label}] acquire without seat must refuse");
    let lead_cmd =
        extract_cmd(&acq_err, "wefton agent spawn --name <name>").replace("<name>", "lead");
    let lead_out = paste_lang(&env, label, lang, &lead_cmd);
    env.lead_id = id_in(&lead_out, "agent_");
    // The walk's `--actor` word from here on: the seat name for the
    // unbound convenience walk, the printed id for the guide form —
    // bound under the leader's normal binding in the bound walk.
    let actor = match mode {
        WalkMode::Name => "agent:lead".to_owned(),
        WalkMode::Id | WalkMode::Bound => format!("agent:{}", env.lead_id),
    };
    let bound = match mode {
        WalkMode::Bound => Some(env.lead_id.as_str()),
        WalkMode::Name | WalkMode::Id => None,
    };
    let acquired = if mode == WalkMode::Bound {
        // A bound leader that types the seat name is refused with the
        // same command and its own id, ready to paste: paste it bound.
        let (named_ok, _, named_err) = env.cmd_mode(
            lang,
            "agent:lead",
            bound,
            &[
                "leader",
                "acquire",
                "--agent",
                "lead",
                "--project",
                &project,
                "--actor",
                "agent:lead",
            ],
        );
        assert!(
            !named_ok && named_err.contains("identity_actor_forbidden"),
            "[{label}] a bound name claim must refuse:\n{named_err}"
        );
        assert!(
            named_err.contains(&format!("--actor agent:{}", env.lead_id)),
            "[{label}] the refusal names no paste-ready id:\n{named_err}"
        );
        let fixed = extract_cmd(&named_err, "wefton leader acquire");
        paste_mode(&env, label, lang, &actor, bound, &fixed)
    } else {
        env.ok_mode(
            label,
            lang,
            &actor,
            bound,
            &[
                "leader",
                "acquire",
                "--agent",
                "lead",
                "--project",
                &project,
                "--actor",
                "agent:lead",
            ],
        )
    };
    assert!(
        acquired.contains(&env.lead_id),
        "[{label}] acquire names no seat id:\n{acquired}"
    );

    // Guide 5+6: brief, task, show (a READY task hires), worker, ask.
    let brief = data.join("brief.md");
    fs::write(
        &brief,
        format!(
            "TIER: T2\nGOAL: Deliver deliverable_{}.txt.\nENTRIES: deliverable_{}.txt\nCHECKS: file committed.\nLIMITS: single file.\nREPORT: commit id.\n",
            row.cli, row.cli
        ),
    )
    .unwrap();
    let task_out = env.ok_mode(
        label,
        lang,
        &actor,
        bound,
        &[
            "task",
            "create",
            "--brief-file",
            brief.to_str().unwrap(),
            "--tier",
            "T2",
            "--project",
            &project,
            "--actor",
            "agent:lead",
        ],
    );
    let task = id_in(&task_out, "task_");
    let show_out = env.ok_mode(
        label,
        lang,
        &actor,
        bound,
        &[
            "task",
            "show",
            &task,
            "--project",
            &project,
            "--actor",
            "agent:lead",
        ],
    );
    let next_line = show_out
        .lines()
        .find(|line| line.starts_with("next:"))
        .unwrap_or("");
    assert!(
        next_line.contains("agent spawn"),
        "[{label}] READY task hires nobody:\n{show_out}"
    );
    let mut spawn_worker = vec![
        "agent",
        "spawn",
        "--name",
        "w1",
        "--task-title",
        "deliver file",
        "--model",
        row.worker_model,
        "--project",
        &project,
        "--actor",
        "agent:lead",
    ];
    if let Some(effort) = row.effort_flag {
        spawn_worker.extend(["--effort", effort]);
    }
    let worker_out = env.ok_mode(label, lang, &actor, bound, &spawn_worker);
    let worker_id = id_in(&worker_out, "agent_");
    env.ok_mode(
        label,
        lang,
        &actor,
        bound,
        &[
            "agent",
            "ask",
            "--agent",
            "w1",
            "--task",
            &task,
            "--project",
            &project,
            "--actor",
            "agent:lead",
        ],
    );

    // Runner off first (the off hint), then start and see it.
    let off_out = env.ok_mode(
        label,
        lang,
        &actor,
        bound,
        &["runner", "status", "--project", &project],
    );
    assert!(
        off_out.contains("wefton runner start"),
        "[{label}] runner-off status names no start:\n{off_out}"
    );
    env.ok_mode(
        label,
        lang,
        &actor,
        bound,
        &[
            "project",
            "limits",
            "set",
            "review.start_retry_s=1",
            "--project",
            &project,
            "--actor",
            "agent:lead",
        ],
    );
    let started = env.ok_mode(
        label,
        lang,
        &actor,
        bound,
        &[
            "runner",
            "start",
            "--project",
            &project,
            "--actor",
            "agent:lead",
            "--interval",
            "0.5",
            "--daemon",
        ],
    );
    assert!(
        started.contains("Runner started") && started.contains("runner status"),
        "[{label}] start says no line:\n{started}"
    );
    env.ok_mode(
        label,
        lang,
        &actor,
        bound,
        &["runner", "status", "--project", &project],
    );
    // Guide wait with a suite-sized timeout (see the header note).
    env.ok_mode(
        label,
        lang,
        &actor,
        bound,
        &[
            "wait",
            "--project",
            &project,
            "--actor",
            "agent:lead",
            "--timeout",
            "30",
        ],
    );
    env.wait_until(label, "worker report", || {
        let (state, updated, runs, messages) = env.report_snapshot(&task);
        (
            state.as_deref() == Some("REPORTED"),
            format!("{state:?}|{updated:?}|{runs}|{messages}"),
        )
    });
    // The lease is short (guide "keep the lead"): renew before the
    // calls below, still by name.
    env.ok_mode(
        label,
        lang,
        &actor,
        bound,
        &[
            "leader",
            "acquire",
            "--agent",
            "lead",
            "--project",
            &project,
            "--actor",
            "agent:lead",
        ],
    );
    // Guide routing lines, as printed.
    env.ok_mode(
        label,
        lang,
        &actor,
        bound,
        &["usage", "report", "--group-by", "runtime"],
    );
    env.ok_mode(label, lang, &actor, bound, &["models", "list"]);
    env.ok_mode(
        label,
        lang,
        &actor,
        bound,
        &["optimize", "status", "--project", &project],
    );
    let show_out = env.ok_mode(
        label,
        lang,
        &actor,
        bound,
        &[
            "task",
            "show",
            &task,
            "--project",
            &project,
            "--actor",
            "agent:lead",
        ],
    );
    let next_line = show_out
        .lines()
        .find(|line| line.starts_with("next:"))
        .unwrap_or("");
    assert!(
        !next_line.contains(&format!("task show {task}")),
        "[{label}] next step is itself:\n{show_out}"
    );

    // Guide accept line: assign waits with the vendor question, the
    // leader answers it, seats the reviewer, and the review proceeds.
    let assign_args = [
        "review",
        "assign",
        "--task",
        &task,
        "--project",
        &project,
        "--actor",
        "agent:lead",
    ];
    let (wait_ok, _, wait_err) = env.cmd_mode(lang, &actor, bound, &assign_args);
    assert!(
        !wait_ok,
        "[{label}] unanswered review must wait, not fall back"
    );
    // The refusal is embedded-bilingual, so one needle set fits both runs.
    for needle in [
        "may a vendor review its own work",
        "wefton settings set review.diversity prefer",
        "wefton login",
        "not independent",
    ] {
        assert!(
            wait_err.contains(needle),
            "[{label}] wait names no question:\n{wait_err}"
        );
    }
    // The diversity answer once by name (idempotent), then verbatim.
    env.ok_mode(
        label,
        lang,
        &actor,
        bound,
        &[
            "settings",
            "set",
            "review.diversity",
            "prefer",
            "--project",
            &project,
            "--actor",
            "agent:lead",
        ],
    );
    let allow = extract_cmd(&wait_err, "wefton settings set review.diversity prefer");
    paste_mode(&env, label, lang, &actor, bound, &allow);
    let (seat_ok, _, seat_err) = env.cmd_mode(lang, &actor, bound, &assign_args);
    assert!(
        seat_ok && !seat_err.contains("error:"),
        "[{label}] assign without reviewer seat must wait for the seat"
    );
    let rev_cmd = extract_cmd(&seat_err, "wefton agent spawn ");
    // The seat command names reviewer-<vendor>, e.g. reviewer-meta.
    let rev_name = format!("reviewer-{}", row.runtime.split('.').next().unwrap());
    assert!(
        rev_cmd.contains(&format!("--name {rev_name}")) && rev_cmd.contains("--role reviewer"),
        "[{label}] seat command names no reviewer seat:\n{seat_err}"
    );
    // Pin the two-model fixture at spawn, as for the worker. A running
    // reviewer may already have a queued request by the time set-model
    // runs. Both commands must give it the same model and effort.
    let mut rev_cmd = format!("{rev_cmd} --model {}", row.reviewer_model);
    if let Some(effort) = row.effort_flag {
        rev_cmd.push_str(&format!(" --effort {effort}"));
    }
    let rev_out = paste_mode(&env, label, lang, &actor, bound, &rev_cmd);
    let _reviewer_id = id_in(&rev_out, "agent_");
    let mut set_model = vec![
        "agent",
        "set-model",
        rev_name.as_str(),
        "--model",
        row.reviewer_model,
        "--project",
        &project,
        "--actor",
        "agent:lead",
    ];
    if let Some(effort) = row.effort_flag {
        set_model.extend(["--effort", effort]);
    }
    env.ok_mode(label, lang, &actor, bound, &set_model);
    let (assign_ok, assign_out, assign_err) = env.cmd_mode(lang, &actor, bound, &assign_args);
    assert!(
        assign_ok,
        "[{label}] assign after the answer failed:\nstdout={assign_out}\nstderr={assign_err}"
    );
    assert!(
        assign_err.contains("same vendor") || assign_out.contains("same vendor"),
        "[{label}] review says no same vendor:\nstdout={assign_out}\nstderr={assign_err}"
    );
    env.wait_until(label, "review verdict", || {
        let (pass, records, updated) = env.verdict_snapshot(&task);
        (pass, format!("{records}|{updated:?}"))
    });
    env.ok_mode(
        label,
        lang,
        &actor,
        bound,
        &[
            "leader",
            "acquire",
            "--agent",
            "lead",
            "--project",
            &project,
            "--actor",
            "agent:lead",
        ],
    );
    let (ver_ok, ver_out, ver_err) = env.cmd_mode(
        lang,
        &actor,
        bound,
        &[
            "review",
            "verify",
            "--task",
            &task,
            "--project",
            &project,
            "--actor",
            "agent:lead",
        ],
    );
    assert!(
        ver_ok,
        "[{label}] verify failed:\nstdout={ver_out}\nstderr={ver_err}"
    );
    assert!(
        ver_out.contains("same_vendor") || ver_err.contains("same vendor"),
        "[{label}] verdict says no same vendor:\nstdout={ver_out}\nstderr={ver_err}"
    );

    // Close before promote is refused: the work must reach main first.
    // Promote from the refusal's printed command, then close again.
    let close_args = [
        "task",
        "close",
        &task,
        "--project",
        &project,
        "--actor",
        "agent:lead",
    ];
    let (ok, output, error) = env.cmd_mode(lang, &actor, bound, &close_args);
    let (close_out, promoted_early) = if ok {
        (output, false)
    } else if error.contains("has not reached main") {
        let promote_cmd = extract_cmd(&error, "wefton review promote");
        promote_with_renew(&env, label, lang, &actor, bound, &promote_cmd);
        let (ok2, out2, err2) = env.cmd_mode(lang, &actor, bound, &close_args);
        assert!(
            ok2,
            "[{label}] close after promote failed:\nstdout={out2}\nstderr={err2}"
        );
        (out2, true)
    } else {
        assert!(
            error.contains("task_close_review_pending")
                || (error.contains("task_close_review_required")
                    && error.contains("queued or unsettled review")),
            "[{label}] {error}"
        );
        let command = extract_cmd(&error, "wefton task close");
        assert!(command.contains("--force"), "{command}");
        (
            paste_mode(&env, label, lang, &actor, bound, &command),
            false,
        )
    };
    if promoted_early {
        assert!(
            close_out.contains("merged=true"),
            "[{label}] expected merged=true after promote:\n{close_out}"
        );
    } else {
        assert!(
            close_out.contains("merged=false"),
            "[{label}] expected merged=false before promote:\n{close_out}"
        );
    }
    let show_out = env.ok_mode(
        label,
        lang,
        &actor,
        bound,
        &[
            "task",
            "show",
            &task,
            "--project",
            &project,
            "--actor",
            "agent:lead",
        ],
    );
    assert!(
        show_out.contains("same_vendor"),
        "[{label}] report says no same vendor:\n{show_out}"
    );
    if !promoted_early {
        let promote_cmd = extract_cmd(&close_out, "wefton review promote");
        promote_with_renew(&env, label, lang, &actor, bound, &promote_cmd);
    }

    // The deliverable merged onto main.
    let merged = repo.join(format!("deliverable_{}.txt", row.cli));
    assert!(merged.is_file(), "[{label}] missing {}", merged.display());
    // Project default: the same show without --project (the
    // --actor flag stays on every call: agent seats cannot use
    // terminal defaults).
    let tip_args = ["task", "show", task.as_str(), "--actor", actor.as_str()];
    let (tip_ok, tip_out, tip_err) = match bound {
        Some(id) => env.cmd_extra(
            lang,
            &tip_args,
            &[
                ("WEFTON_PROJECT", project.as_str()),
                ("WEFTON_AGENT_ID", id),
            ],
        ),
        None => env.cmd_extra(lang, &tip_args, &[("WEFTON_PROJECT", project.as_str())]),
    };
    assert!(
        tip_ok,
        "[{label}] env-tip show failed:\nstdout={tip_out}\nstderr={tip_err}"
    );
    assert!(
        tip_out.contains(&task),
        "[{label}] env-tip show names no task:\n{tip_out}"
    );

    // Stop the runner, by name.
    let mut stop_err = String::new();
    let mut stopped = false;
    for _ in 0..5 {
        let (ok, _, err) = env.cmd_mode(
            lang,
            &actor,
            bound,
            &[
                "runner",
                "stop",
                "--project",
                &project,
                "--actor",
                "agent:lead",
            ],
        );
        if ok {
            stopped = true;
            break;
        }
        stop_err = err;
        std::thread::sleep(Duration::from_millis(500));
    }
    assert!(stopped, "[{label}] runner stop failed: {stop_err}");

    // Guide "message to a live worker", by name, after the runner
    // stopped: sent mid-walk, its own worker turn would move the tip
    // and stale the verdict above.
    env.ok_mode(
        label,
        lang,
        &actor,
        bound,
        &[
            "message",
            "send",
            "w1",
            "walk says hello",
            "--project",
            &project,
            "--actor",
            "agent:lead",
        ],
    );

    // Nothing stalls here, so session run
    // refuses; by name (unbound) it refuses exactly like the walk's own
    // actor shape.
    let by_name = env.cmd_lang(
        lang,
        &[
            "session",
            "run",
            "--agent",
            "w1",
            "--project",
            &project,
            "--actor",
            "agent:lead",
        ],
    );
    let by_id = env.cmd_mode(
        lang,
        &actor,
        bound,
        &[
            "session",
            "run",
            "--agent",
            &worker_id,
            "--project",
            &project,
            "--actor",
            &format!("agent:{}", env.lead_id),
        ],
    );
    assert_eq!(
        by_name, by_id,
        "[{label}] session run differs by name vs by id"
    );

    // The audit holds the true id: every actor attribution the walk
    // wrote names the id, never the seat name it typed.
    assert_audit_holds_ids(&env, label, &["lead", "w1", rev_name.as_str()]);
}

#[test]
fn real_iso_firstday_walk_guide_names_en() {
    verify_guide_prints_workflow();
    run_walk_row(&VENDORS[1], "en", WalkMode::Name);
}

#[test]
fn real_iso_firstday_walk_guide_names_zh() {
    verify_guide_prints_workflow();
    run_walk_row(&VENDORS[1], "zh-TW", WalkMode::Name);
}

#[test]
fn real_iso_firstday_walk_guide_ids_en() {
    verify_guide_prints_workflow();
    run_walk_row(&VENDORS[1], "en", WalkMode::Id);
}

#[test]
fn real_iso_firstday_walk_guide_ids_zh() {
    verify_guide_prints_workflow();
    run_walk_row(&VENDORS[1], "zh-TW", WalkMode::Id);
}

#[test]
fn real_iso_firstday_walk_guide_bound_en() {
    verify_guide_prints_workflow();
    run_walk_row(&VENDORS[1], "en", WalkMode::Bound);
}

#[test]
fn real_iso_firstday_walk_guide_bound_zh() {
    verify_guide_prints_workflow();
    run_walk_row(&VENDORS[1], "zh-TW", WalkMode::Bound);
}

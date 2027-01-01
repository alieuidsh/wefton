//! ACCEPTANCE: SILENTOK
use crate::harness::{Prod, ext::run_wefton, review_loop::PROJECT};

fn refused(args: &[&str], expected: &str) {
    let temp = tempfile::tempdir().unwrap();
    let output = run_wefton(temp.path(), args);
    let text = format!("{}{}", output.stdout_str(), output.stderr_str());
    assert!(
        !output.status.success() && text.contains(expected),
        "{args:?} {text}"
    );
}

#[test]
fn setup_no_refuses_a_billable_check_before_provider_lookup() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(
        temp.path().join("context.json"),
        br#"{"answers":{"allowApiKeyModels":"off"}}"#,
    )
    .unwrap();
    let output = run_wefton(
        temp.path(),
        &[
            "api-route",
            "check",
            "--provider",
            "demo",
            "--actor",
            "human:test",
        ],
    );
    let text = format!("{}{}", output.stdout_str(), output.stderr_str());
    assert!(
        !output.status.success() && text.contains("choose Pi in setup"),
        "{text}"
    );
}

#[test]
fn setup_no_refuses_explicit_paid_spawn_before_mutation() {
    let host = Prod::new();
    host.seed_project(PROJECT);
    std::fs::write(
        host.data_dir().join("context.json"),
        br#"{"answers":{"allowApiKeyModels":"off"}}"#,
    )
    .unwrap();
    let output = run_wefton(
        host.data_dir(),
        &[
            "agent",
            "spawn",
            "--actor",
            "human:test",
            "--project",
            PROJECT,
            "--role",
            "worker",
            "--name",
            "worker",
            "--task-title",
            "demo",
            "--runtime",
            "pi.pi",
            "--model",
            "demo",
        ],
    );
    let text = format!("{}{}", output.stdout_str(), output.stderr_str());
    assert!(
        !output.status.success() && text.contains("choose Pi in setup"),
        "{text}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn setup_no_refuses_pi_selection_and_fetch_before_installing() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    let fetch = run_wefton(&data, &["setup", "fetch", "--runtime", "pi.pi", "--json"]);
    assert_eq!(fetch.status.code(), Some(2), "{}", fetch.stdout_str());
    assert!(fetch.stdout_str().contains("api_key_models_disabled"));
    assert!(!data.exists());

    let answers = temp.path().join("answers.json");
    std::fs::write(
        &answers,
        br#"{"runtime":"pi.pi","allowApiKeyModels":"off"}"#,
    )
    .unwrap();
    let setup = run_wefton(
        &data,
        &[
            "setup",
            "--json",
            "--answers-file",
            answers.to_str().unwrap(),
            "--confirm",
            "--actor",
            "human:test",
        ],
    );
    let shown = format!("{}{}", setup.stdout_str(), setup.stderr_str());
    assert!(
        !setup.status.success() && shown.contains("api_key_models_disabled"),
        "{shown}"
    );
    assert!(!data.join("runtimes/fetched/pi.pi").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn setup_fetch_pi_unusable_directory_offers_a_rename_without_a_command() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data\n");
    let fetch = run_wefton(&data, &["setup", "fetch", "--runtime", "pi.pi", "--json"]);
    assert_eq!(fetch.status.code(), Some(2));
    let text = fetch.stdout_str();
    assert!(text.contains("api_key_models_disabled"), "{text}");
    assert!(text.contains("Rename the data folder"), "{text}");
    assert!(
        !text.contains("run `") && !text.contains("請執行 `"),
        "{text}"
    );
    assert!(!data.exists());
}

#[test]
fn setup_agent_choosing_pi_is_refused_to_the_person() {
    // Choosing Pi IS the Yes to paid-by-use API keys, so only a
    // person can choose it: an agent's choice is refused before the
    // probe runs anything.
    let temp = tempfile::tempdir().unwrap();
    let answers = temp.path().join("answers.json");
    std::fs::write(&answers, br#"{"runtime":" Pi "}"#).unwrap();
    let output = run_wefton(
        temp.path(),
        &[
            "setup",
            "--json",
            "--answers-file",
            answers.to_str().unwrap(),
            "--actor",
            "agent:fixture",
        ],
    );
    let shown = format!("{}{}", output.stdout_str(), output.stderr_str());
    assert_eq!(output.status.code(), Some(2), "{shown}");
    assert!(
        shown.contains("Only a person can choose Pi") && shown.contains("api_key_models_disabled"),
        "{shown}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn setup_person_choosing_pi_passes_the_consent_gate() {
    // The person's Pi choice IS the Yes: setup never answers it with
    // the consent refusal, whatever the probe finds afterwards. The
    // explicit binary keeps the run from fetching anything.
    let temp = tempfile::tempdir().unwrap();
    let answers = temp.path().join("answers.json");
    std::fs::write(&answers, br#"{"runtime":" Pi "}"#).unwrap();
    let output = run_wefton(
        temp.path(),
        &[
            "setup",
            "--json",
            "--answers-file",
            answers.to_str().unwrap(),
            "--actor",
            "human:test",
            "--runtime-binary",
            "/bin/true",
        ],
    );
    let shown = format!("{}{}", output.stdout_str(), output.stderr_str());
    assert!(
        !shown.contains("api_key_models_disabled"),
        "the person's choice passes the gate: {shown}"
    );
    // Whatever the probe finds afterwards, the answers themselves
    // are never refused as invalid here.
    assert_ne!(output.status.code(), Some(2), "{shown}");
}

#[test]
fn close_redirects_report_fields() {
    for field in ["--summary", "--artifact", "--check"] {
        refused(
            &[
                "task",
                "close",
                "task-7",
                "--actor",
                "human:test",
                field,
                "marker",
            ],
            "task report",
        );
    }
}

#[test]
fn resume_refuses_start_and_status_flags() {
    for extra in [
        &["--project", "other"][..],
        &["--paused"],
        &["--interval", "2"],
        &["--once"],
        &["--no-restart"],
        &["--daemon"],
        &["--since", "1"],
        &["--keep-auto-start"],
    ] {
        refused(&[&["runner", "resume"][..], extra].concat(), extra[0]);
    }
}

#[test]
fn agent_cannot_start_a_session_over_quota() {
    refused(
        &[
            "session",
            "run",
            "--agent",
            "a1",
            "--actor",
            "agent:a1",
            "--project",
            PROJECT,
            "--ignore-quota",
            "--once",
        ],
        "--ignore-quota",
    );
}

#[test]
fn restore_rejects_replace_before_opening_the_backup() {
    refused(
        &["backup", "restore", "absent", "--replace-audit"],
        "--replace-audit",
    );
}

#[test]
fn help_names_the_project_update_switch() {
    let temp = tempfile::tempdir().unwrap();
    let output = run_wefton(temp.path(), &["help", "maintenance"]);
    let text = format!("{}{}", output.stdout_str(), output.stderr_str());
    assert!(
        output.status.success()
            && text.contains("runtimes.auto_update")
            && !text.contains("cliUpdates"),
        "{text}"
    );
}

#[test]
fn a_project_can_restrict_paid_models_but_cannot_overrule_setup() {
    use wefton_foundation::core_error::JsonValue;
    let host = Prod::new();
    host.seed_project(PROJECT);
    let data = host.data_dir();
    let check = |expected: &str| {
        // No route exists. The allowed case must reach provider lookup.
        let out = run_wefton(
            data,
            &[
                "api-route",
                "check",
                "--provider",
                "missing",
                "--project",
                PROJECT,
                "--actor",
                "human:test",
            ],
        );
        let shown = format!("{}{}", out.stdout_str(), out.stderr_str());
        assert!(!out.status.success() && shown.contains(expected), "{shown}");
    };
    let set = |allow| {
        host.state_inputs()
            .state
            .store()
            .update("projects", PROJECT, None, &mut |row| {
                row.fields.insert(
                    "policy".into(),
                    JsonValue::Object(
                        [(
                            "limits".into(),
                            JsonValue::Object(
                                [(
                                    "routing".into(),
                                    JsonValue::Object(
                                        [("allow_api_key_models".into(), JsonValue::Bool(allow))]
                                            .into(),
                                    ),
                                )]
                                .into(),
                            ),
                        )]
                        .into(),
                    ),
                );
                Ok(None)
            })
            .unwrap()
    };
    let setup = data.join("context.json");
    check("choose Pi in setup");
    std::fs::write(&setup, br#"{"answers":{"allowApiKeyModels":"on"}}"#).unwrap();
    check("--provider missing");
    set(false);
    check("choose Pi in setup");
    set(true);
    check("--provider missing");
    std::fs::write(&setup, br#"{"answers":{"allowApiKeyModels":"off"}}"#).unwrap();
    check("choose Pi in setup");
    std::fs::write(&setup, "{").unwrap();
    check("invalid JSON");
}

#[test]
fn settings_show_explains_the_active_sandbox_checks() {
    use wefton_foundation::core_error::JsonValue;
    let host = Prod::new();
    host.seed_project(PROJECT);
    host.state_inputs()
        .state
        .store()
        .update("projects", PROJECT, None, &mut |row| {
            let Some(JsonValue::Object(policy)) = row.fields.get_mut("policy") else {
                panic!()
            };
            let name = JsonValue::String("lint".into());
            policy.insert("required_checks".into(), JsonValue::Array(vec![name]));
            policy.insert(
                "sandbox_checks".into(),
                JsonValue::Object([("lint".into(), JsonValue::String("check-lint".into()))].into()),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    let out = run_wefton(
        host.data_dir(),
        &["settings", "show", "--project", PROJECT, "--json"],
    );
    assert!(out.status.success(), "{}", out.stderr_str());
    let shown: serde_json::Value = serde_json::from_str(&out.stdout_str()).unwrap();
    let rows = shown["settings"].as_array().unwrap();
    for row in rows {
        assert!(!row["meaning"].as_str().unwrap().is_empty(), "{row}");
    }
    for (key, marker) in [
        ("project.checks", "check-lint"),
        ("project.requiredChecks", "lint"),
    ] {
        let row = rows.iter().find(|r| r["key"] == key).unwrap();
        assert!(row["value"].as_str().unwrap().contains(marker), "{row}");
    }
}

#[test]
fn runner_resume_cannot_report_a_capped_pass_as_success() {
    let host = Prod::new();
    // All runners have auto_start=false. No child runner should start.
    for n in 0..101 {
        host.seed_project(&format!("project_{n:032x}"));
    }
    let out = run_wefton(host.data_dir(), &["runner", "resume", "--json"]);
    assert!(!out.status.success(), "{}", out.stdout_str());
    let result: serde_json::Value = serde_json::from_str(&out.stdout_str()).unwrap();
    assert_eq!(result["ok"], false);
    assert_eq!(result["capped"], true);
    assert_eq!(result["started"], serde_json::json!([]));
}

// --- The review attacks, through the installed program ---

fn r4_text(out: &crate::harness::ext::CliOutput) -> String {
    format!("{}{}", out.stdout_str(), out.stderr_str())
}

/// Every file under `root` as (relative path, bytes), sorted: a refused
/// setup must leave this exactly as it was.
fn r4_snapshot(root: &std::path::Path) -> Vec<(String, Vec<u8>)> {
    let mut files = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(_) => continue,
            };
            let path = entry.path();
            if path.is_dir() {
                files.push((
                    format!("{}/", path.strip_prefix(root).unwrap().display()),
                    Vec::new(),
                ));
                stack.push(path);
            } else if let Ok(bytes) = std::fs::read(&path) {
                let relative = path
                    .strip_prefix(root)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .into_owned();
                files.push((relative, bytes));
            }
        }
    }
    files.sort();
    files
}

#[test]
fn r5_refused_setup_preserves_fresh_and_live_data_byte_for_byte() {
    let temp = tempfile::tempdir().unwrap();
    let fresh = temp.path().join("fresh");
    let old = Prod::new();
    old.seed_project(PROJECT);
    let ttl = std::time::Duration::from_secs(600);
    let leases =
        wefton_agents::lease_store::lease_store(old.state_inputs().state.clone(), ttl).unwrap();
    wefton_agents::lease_store::acquire_lease(
        &leases,
        PROJECT,
        "agent_00000000000000000000000000000001",
        "human:alice",
        ttl,
        std::time::SystemTime::now(),
    )
    .unwrap();
    assert!(old.data_dir().join("audit.log").exists());
    let on = temp.path().join("on.json");
    let login = temp.path().join("login.json");
    std::fs::write(&on, r#"{"allowApiKeyModels":"on"}"#).unwrap();
    std::fs::write(&login, r#"{"loginRuntimes":["pi.pi"]}"#).unwrap();
    let path = on.to_str().unwrap();
    let pi = temp.path().join("pi");
    std::fs::write(&pi, b"must never be run").unwrap();
    for data in [fresh.as_path(), old.data_dir()] {
        let before = r4_snapshot(data);
        for options in [
            vec![
                "--actor",
                "human:alice",
                "--actor=agent:bob",
                "--answers-file",
                path,
                "--confirm",
            ],
            vec!["--confirm", "--confirm"],
            vec!["--confirm", "--confirmed"],
            vec!["--runtime-binary", pi.to_str().unwrap()],
            vec![
                "--runtime-binary",
                pi.to_str().unwrap(),
                "--answers-file",
                path,
                "--actor",
                "human:alice",
            ],
            vec!["--answers-file", path, "--confirm"],
            vec!["--answers-file", login.to_str().unwrap()],
            vec!["--variant", "plain", "--json"],
            vec!["--review", "bogus"],
            vec!["--actor", "invalid"],
            vec!["--data-dir", data.to_str().unwrap()],
            vec!["--operation", "skills", "--operation=skills"],
            vec!["--candidate-probe", "--candidate-probe"],
        ] {
            let mut args = vec!["setup", "--json"];
            args.extend(options);
            let output = run_wefton(data, &args);
            assert!(!output.status.success(), "{args:?} {}", r4_text(&output));
            assert!(!fresh.exists(), "{args:?}");
            assert_eq!(r4_snapshot(data), before, "{args:?}");
        }
    }
}

#[test]
fn r5_paid_preview_never_probes_or_registers() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    let on = temp.path().join("on.json");
    std::fs::write(&on, r#"{"allowApiKeyModels":"on","runtime":"pi.pi"}"#).unwrap();
    let out = run_wefton(
        &data,
        &[
            "setup",
            "--answers-file",
            on.to_str().unwrap(),
            "--actor",
            "human:alice",
            "--runtime",
            "pi.pi",
            "--runtime-binary",
            "pi",
            "--json",
        ],
    );
    let text = r4_text(&out);
    assert!(
        text.contains("preview")
            && text.contains("--confirm")
            && text.contains("allowApiKeyModels"),
        "{text}"
    );
    assert!(!data.exists(), "{text}");
}

#[test]
fn r4_duplicate_answers_file_is_refused_before_any_fetch() {
    // `--answers-file empty --answers-file on` fetched pi before
    // refusing (or admitted it for a bound agent). Now the repeat itself
    // is refused before anything is created, let alone fetched.
    for order in [false, true] {
        for actor in [None, Some("agent:lead")] {
            let temp = tempfile::tempdir().unwrap();
            let data = temp.path().join("data");
            let empty = temp.path().join("empty.json");
            let on = temp.path().join("on.json");
            std::fs::write(&empty, "{}").unwrap();
            std::fs::write(&on, r#"{"allowApiKeyModels":"on"}"#).unwrap();
            let (first, second) = if order {
                (on.to_str().unwrap(), empty.to_str().unwrap())
            } else {
                (empty.to_str().unwrap(), on.to_str().unwrap())
            };
            let mut args = vec![
                "setup",
                "--answers-file",
                first,
                "--answers-file",
                second,
                "--confirm",
                "--json",
            ];
            if let Some(actor) = actor {
                args.push("--actor");
                args.push(actor);
            }
            let out = run_wefton(&data, &args);
            let text = r4_text(&out);
            assert!(
                !out.status.success(),
                "order={order} actor={actor:?}: {text}"
            );
            assert!(
                text.contains("takes one value"),
                "order={order} actor={actor:?}: {text}"
            );
            assert!(
                !data.exists(),
                "order={order} actor={actor:?}: a refused setup creates nothing"
            );
        }
    }
}

#[test]
fn r4_refused_opt_in_changes_nothing_to_the_byte() {
    // A refused paid opt-in said "Nothing was changed" while
    // creating sandbox config, the database and effects. Now the refusal
    // comes before the data folder, so it is true to the byte.
    for actor in [None, Some("agent:lead")] {
        // A fresh data dir stays absent.
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        let on = temp.path().join("on.json");
        std::fs::write(&on, r#"{"allowApiKeyModels":"on"}"#).unwrap();
        let mut args = vec![
            "setup",
            "--answers-file",
            on.to_str().unwrap(),
            "--confirm",
            "--json",
        ];
        if let Some(actor) = actor {
            args.push("--actor");
            args.push(actor);
        }
        let out = run_wefton(&data, &args);
        let text = r4_text(&out);
        assert!(!out.status.success(), "actor={actor:?}: {text}");
        assert!(
            text.contains("Nothing was changed"),
            "actor={actor:?}: {text}"
        );
        assert!(
            !data.exists(),
            "actor={actor:?}: a refused setup creates nothing"
        );

        // An existing data dir is byte-identical after the refusal.
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        std::fs::create_dir_all(data.join("sandbox")).unwrap();
        std::fs::write(data.join("context.json"), r#"{"answers":{}}"#).unwrap();
        std::fs::write(data.join("sandbox/keep.json"), "{}").unwrap();
        let before = r4_snapshot(&data);
        assert!(!before.is_empty());
        let on = temp.path().join("on.json");
        std::fs::write(&on, r#"{"allowApiKeyModels":"on"}"#).unwrap();
        let mut args = vec![
            "setup",
            "--answers-file",
            on.to_str().unwrap(),
            "--confirm",
            "--json",
        ];
        if let Some(actor) = actor {
            args.push("--actor");
            args.push(actor);
        }
        let out = run_wefton(&data, &args);
        let text = r4_text(&out);
        assert!(!out.status.success(), "actor={actor:?}: {text}");
        assert_eq!(
            r4_snapshot(&data),
            before,
            "actor={actor:?}: a refused setup changes nothing"
        );
    }
}

#[test]
fn r4_refused_pi_selection_creates_nothing() {
    // A refused `--runtime pi.pi` selection wrote
    // the database, the audit log and effects first. Now it is refused
    // before the data folder exists.
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    let out = run_wefton(
        &data,
        &[
            "setup",
            "--runtime",
            "pi.pi",
            "--confirm",
            "--actor",
            "human:bob",
            "--json",
        ],
    );
    let text = r4_text(&out);
    assert!(!out.status.success(), "{text}");
    assert!(text.contains("api_key_models_disabled"), "{text}");
    assert!(!data.exists(), "a refused selection creates nothing");
}

#[test]
fn r4_a_repeated_option_is_refused_on_every_command() {
    // R4 (3): an option given twice is refused everywhere, in one place
    // in the parser. The parse refusal lands before any person check.
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    let out = run_wefton(
        &data,
        &["setup", "--runtime", "a", "--runtime", "b", "--json"],
    );
    let text = r4_text(&out);
    assert!(!out.status.success(), "{text}");
    assert!(text.contains("takes one value"), "{text}");
    // api-route maps parse failures to its usage: the repeated option is
    // refused with usage, while a single one parses past it (into the
    // person/store error). The contrast proves the repeat is refused.
    let out = run_wefton(
        &data,
        &["api-route", "check", "--provider", "a", "--provider", "b"],
    );
    let text = r4_text(&out);
    assert!(!out.status.success(), "{text}");
    assert!(text.contains("use: wefton api-route"), "{text}");
    let out = run_wefton(&data, &["api-route", "check", "--provider", "a", "--json"]);
    let text = r4_text(&out);
    assert!(!out.status.success(), "{text}");
    assert!(
        !text.contains("use: wefton api-route"),
        "a single option parses past usage: {text}"
    );
}

#[test]
fn r4_a_repeated_switch_is_refused() {
    // Switches repeat no more than valued options do: one --json parses
    // past usage, two are refused with it.
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    let out = run_wefton(
        &data,
        &["api-route", "check", "--provider", "a", "--json", "--json"],
    );
    let text = r4_text(&out);
    assert!(!out.status.success(), "{text}");
    assert!(text.contains("use: wefton api-route"), "{text}");
    let out = run_wefton(&data, &["api-route", "check", "--provider", "a", "--json"]);
    let text = r4_text(&out);
    assert!(!out.status.success(), "{text}");
    assert!(
        !text.contains("use: wefton api-route"),
        "a single switch parses past usage: {text}"
    );
}

#[test]
fn r4_refused_setup_over_mcp_legacy_fetches_nothing() {
    // The duplicate `--answers-file` pair fetched pi
    // through the legacy surface too. The shared parser refuses it there
    // as well, before anything is created.
    use std::io::Write as _;
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    // The MCP audit record needs a folder to land in; the setup itself
    // must still create nothing under it.
    std::fs::create_dir_all(&data).unwrap();
    let empty = temp.path().join("empty.json");
    let on = temp.path().join("on.json");
    std::fs::write(&empty, "{}").unwrap();
    std::fs::write(&on, r#"{"allowApiKeyModels":"on"}"#).unwrap();
    let args = serde_json::json!([
        "--answers-file",
        empty.to_str().unwrap(),
        "--answers-file",
        on.to_str().unwrap(),
        "--confirm",
        "--json",
    ]);
    let call = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{{\"name\":\"setup\",\"arguments\":{{\"args\":{args}}}}}}}\n"
    );
    let mut child = crate::harness::ext::wefton_command()
        .args(["mcp", "--mcp-surface", "legacy", "--data-dir"])
        .arg(&data)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(format!("{call}{}\n", r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"setup","arguments":{"args":[],"ar\u0067s":["--confirm"]}}}"#).as_bytes())
        .unwrap();
    drop(child.stdin.take());
    let out = child.wait_with_output().unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(text.contains("takes one value"), "{text}");
    assert!(text.contains("duplicate or invalid setup option"), "{text}");
    assert!(
        !data.join("runtimes").exists(),
        "a refused MCP setup fetches nothing: {text}"
    );
}

#[cfg(target_os = "linux")]
pub(crate) fn r4_require_bwrap() {
    let ok = std::process::Command::new("bwrap")
        .args([
            "--ro-bind",
            "/",
            "/",
            "--unshare-pid",
            "--unshare-net",
            "--",
            "/usr/bin/true",
        ])
        .status()
        .is_ok_and(|status| status.success());
    assert!(ok, "real_iso requires a working bubblewrap sandbox");
}

#[cfg(target_os = "linux")]
pub(crate) fn r4_sri(bytes: &[u8]) -> String {
    use base64::Engine as _;
    use sha2::{Digest, Sha512};
    format!(
        "sha512-{}",
        base64::engine::general_purpose::STANDARD.encode(Sha512::digest(bytes))
    )
}

/// A loopback file server for one blob, for the installed binary.
#[cfg(target_os = "linux")]
fn r4_serve(body: Vec<u8>) -> (u16, std::thread::JoinHandle<()>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = std::thread::spawn(move || {
        for stream in listener.incoming().take(32) {
            let mut stream = match stream {
                Ok(stream) => stream,
                Err(_) => break,
            };
            let mut head = [0u8; 4096];
            let _ = stream.read(&mut head);
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(reply.as_bytes());
            let _ = stream.write_all(&body);
        }
    });
    (port, handle)
}

#[cfg(target_os = "linux")]
pub(crate) fn r4_registry_has_pi(data: &std::path::Path) -> bool {
    let path = data.join("runtimes").join("registry.json");
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    text.contains("\"pi.pi\"")
}

/// Hash a bounded member from the archive bytes the test serves.
#[cfg(target_os = "linux")]
pub(crate) fn r4_archive_member_sha256(archive: &[u8], member: &str) -> String {
    use sha2::Digest as _;
    use std::io::Read as _;
    let gzip = flate2::read::GzDecoder::new(archive).take(512 * 1024 * 1024);
    let mut tar = tar::Archive::new(gzip);
    for (index, entry) in tar.entries().expect("read pi archive").enumerate() {
        assert!(index < 10_000, "too many pi archive entries");
        let mut entry = entry.expect("read pi archive entry");
        if entry.path().expect("read pi archive path") != std::path::Path::new(member) {
            continue;
        }
        assert!(
            entry.header().entry_type().is_file(),
            "{member} is not a file"
        );
        assert!(entry.size() <= 1024 * 1024, "{member} is too large");
        let mut contents = Vec::new();
        entry
            .read_to_end(&mut contents)
            .expect("read pi archive member");
        return wefton_contracts::runtime_list::hex(&sha2::Sha256::digest(&contents));
    }
    panic!("pi archive has no {member}");
}

/// Whether the whole archive stream unpacks: every entry header and
/// every file's bytes, within the same bounds the member hash uses. A
/// fixture that cannot unpack (truncated or corrupt on the host) fails
/// the test's precondition, so the caller skips instead of failing on
/// the host's file.
#[cfg(target_os = "linux")]
pub(crate) fn r4_archive_unpacks(archive: &[u8]) -> bool {
    use std::io::Read as _;
    let mut budget: u64 = 512 * 1024 * 1024;
    let gzip = flate2::read::GzDecoder::new(archive).take(512 * 1024 * 1024);
    let mut tar = tar::Archive::new(gzip);
    let Ok(entries) = tar.entries() else {
        return false;
    };
    let mut count = 0usize;
    for entry in entries {
        count += 1;
        if count > 10_000 {
            return false;
        }
        let mut entry = match entry {
            Ok(entry) => entry,
            Err(_) => return false,
        };
        if entry.path().is_err() {
            return false;
        }
        if entry.header().entry_type().is_file() {
            let mut chunk = [0u8; 8192];
            loop {
                match entry.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => {
                        budget = match budget.checked_sub(n as u64) {
                            Some(left) => left,
                            None => return false,
                        };
                    }
                    Err(_) => return false,
                }
            }
        }
    }
    count > 0
}

/// The production floor with its pi block pinned to the reviewed
/// release: version, executable path and hash, plus package.json, which
/// pi reads its version from. The rows carry no download and no manifest
/// URL, so fetching falls through to the loopback table and nothing
/// touches the internet.
#[cfg(target_os = "linux")]
pub(crate) fn r4_pi_floor(
    package_json_sha: &str,
) -> wefton_contracts::runtime_list::document::ListDocument {
    // Fresh dates: a fetched list with the floor's stale dates is expired.
    let mut floor = crate::harness::time_fmt::list_for_signing();
    let mut block = floor
        .clis
        .iter()
        .find(|block| block.runtime_id == "openai.codex")
        .unwrap()
        .clone();
    block.runtime_id = "pi.pi".to_owned();
    block.protocol_id = "pi.pi.one-shot.v1".to_owned();
    block.min_version = "1.10.0".to_owned();
    // The fixture serves one Pi release, even when Codex has several versions.
    block.versions.truncate(1);
    for row in block.versions.iter_mut() {
        row.version = "1.10.0".to_owned();
        row.admission = "signed".to_owned();
        for platform in row.platforms.iter_mut() {
            platform.download = None;
            platform.manifest_url = None;
            platform.executable.relpath = "pi/pi".to_owned();
            platform.executable.sha256 =
                "751cbf0ae60a3783a90c9490798cfdd79fa2e49fda1125ea8a87658af6a1b4f2".to_owned();
            platform.helpers = vec![wefton_contracts::runtime_list::document::HelperEntry {
                name: "package.json".to_owned(),
                relpath: "pi/package.json".to_owned(),
                sha256: package_json_sha.to_owned(),
                gates_nested_sandbox_off: false,
            }];
        }
    }
    match floor
        .clis
        .iter_mut()
        .find(|block| block.runtime_id == "pi.pi")
    {
        Some(base) => *base = block,
        None => floor.clis.push(block),
    }
    // A fetched list must be newer than the floor it replaces.
    floor.sequence = floor.sequence.saturating_add(1);
    floor
}

/// The fixture envelope: RFC 8032 test vector 1 signs the
/// document, and the debug build trusts that key under
/// WEFTON_TEST_RUNTIME_LIST=sr-rp-05.
#[cfg(target_os = "linux")]
pub(crate) fn r4_signed_envelope(
    document: &wefton_contracts::runtime_list::document::ListDocument,
) -> Vec<u8> {
    use base64::Engine as _;
    let payload = wefton_contracts::runtime_list::document::render_document(document);
    let seed = [
        0x9d, 0x61, 0xb1, 0x9d, 0xef, 0xfd, 0x5a, 0x60, 0xba, 0x84, 0x4a, 0xf4, 0x92, 0xec, 0x2c,
        0xc4, 0x44, 0x49, 0xc5, 0x69, 0x7b, 0x32, 0x69, 0x19, 0x70, 0x3b, 0xac, 0x03, 0x1c, 0xae,
        0x7f, 0x60,
    ];
    let signer = ring::signature::Ed25519KeyPair::from_seed_unchecked(&seed).unwrap();
    let signature = signer.sign(&payload);
    serde_json::to_vec(&serde_json::json!({
        "key_id": "sr-rp-05-fixture",
        "payload": base64::engine::general_purpose::STANDARD.encode(payload),
        "signature": base64::engine::general_purpose::STANDARD.encode(signature.as_ref()),
    }))
    .unwrap()
}

#[test]
#[cfg(target_os = "linux")]
fn real_iso_r4_no_setup_never_readmits_pi_without_consent() {
    // With a fetched pi tree on disk, a signed row
    // for it, and the stored answer off, setup re-admitted pi (executing
    // it in the probe) while hiding the row after the fact. Now pi is
    // refused before the probe, so no execution and no admission happen
    // at all. (The kept-record variant differs only in which exception
    // fires inside the probe; the consent gates sit above all of them.)
    let archive = match std::env::var_os("WEFTON_PI_ARCHIVE").map(std::path::PathBuf::from) {
        Some(path) if path.is_file() => path,
        _ => {
            println!("SKIPPED: needs WEFTON_PI_ARCHIVE=/path/to/pi-linux-x64.tar.gz");
            return;
        }
    };
    r4_require_bwrap();
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    let home = temp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let bytes = std::fs::read(&archive).unwrap();
    if !r4_archive_unpacks(&bytes) {
        println!("SKIPPED: WEFTON_PI_ARCHIVE does not unpack (truncated or corrupt fixture)");
        return;
    }
    let (port, _server) = r4_serve(bytes.clone());
    let table = serde_json::json!([{
        "runtime_id": "pi.pi",
        "channel": "stable",
        "version": "1.10.0",
        "source_kind": "https_archive",
        "artifacts": [{
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "url": format!("http://127.0.0.1:{port}/pi.tgz"),
            "sri": r4_sri(&bytes),
            "triple": "x86_64-unknown-linux-gnu",
            "windows": false,
            "max_bytes": bytes.len() as u64 + 1024,
            "entry": "pi/pi",
        }],
    }]);
    let table_file = temp.path().join("table.json");
    std::fs::write(&table_file, table.to_string()).unwrap();
    let package_json_sha = r4_archive_member_sha256(&bytes, "pi/package.json");
    let list_file = temp.path().join("list.json");
    std::fs::write(
        &list_file,
        r4_signed_envelope(&r4_pi_floor(&package_json_sha)),
    )
    .unwrap();
    let run = |args: &[&str]| {
        let mut command = crate::harness::ext::wefton_command();
        command
            .args(args)
            .arg("--data-dir")
            .arg(&data)
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .env("WEFTON_TEST_FETCH_TABLE", &table_file)
            .env("WEFTON_TEST_RUNTIME_LIST", "sr-rp-05")
            .env(
                "WEFTON_RUNTIME_LIST_URL",
                format!("file://{}", list_file.display()),
            );
        let output = crate::harness::ext::run_command_timeout(
            &mut command,
            std::time::Duration::from_secs(300),
        )
        .unwrap_or_else(|timed_out| panic!("{timed_out}"));
        crate::harness::ext::CliOutput {
            status: output.status,
            stdout: output.stdout,
            stderr: output.stderr,
        }
    };
    // 1. A stored Yes plus `setup fetch` admits pi: the fetched tree, the
    // registry row and the kept admission record are all on disk.
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(
        data.join("context.json"),
        r#"{"answers":{"allowApiKeyModels":"on"}}"#,
    )
    .unwrap();
    let out = run(&[
        "setup",
        "fetch",
        "--runtime",
        "pi.pi",
        "--actor",
        "human:owner",
        "--json",
    ]);
    let text = r4_text(&out);
    assert!(
        out.status.success(),
        "fetch admits pi status={}: {text}",
        out.status
    );
    assert!(
        r4_registry_has_pi(&data),
        "fetch admits pi: {text} registry={:?}",
        std::fs::read_to_string(data.join("runtimes").join("registry.json")).unwrap_or_default()
    );
    assert!(
        data.join("runtimes").join("fetched").join("pi.pi").exists(),
        "the fetched tree is the test's precondition: {text}"
    );
    // 2. Flip the stored answer off and drop the registry row, keeping the
    // fetched tree and the kept record.
    std::fs::write(
        data.join("context.json"),
        r#"{"answers":{"allowApiKeyModels":"off"}}"#,
    )
    .unwrap();
    let registry: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(data.join("runtimes").join("registry.json")).unwrap(),
    )
    .unwrap();
    let kept: Vec<serde_json::Value> = registry["runtimes"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["id"] != "pi.pi")
        .cloned()
        .collect();
    std::fs::write(
        data.join("runtimes").join("registry.json"),
        serde_json::json!({"version": 1, "runtimes": kept}).to_string(),
    )
    .unwrap();
    assert!(
        !r4_registry_has_pi(&data),
        "the test's own surgery dropped the pi row"
    );

    // 3. A plain setup with the answer off must neither execute nor
    // re-admit pi, even though the tree and the record sit there.
    let off = temp.path().join("off.json");
    std::fs::write(&off, r#"{"allowApiKeyModels":"off"}"#).unwrap();
    let out = run(&[
        "setup",
        "--answers-file",
        off.to_str().unwrap(),
        "--confirm",
        "--actor",
        "human:owner",
        "--json",
    ]);
    let text = r4_text(&out);
    assert!(
        data.join("runtimes").join("fetched").join("pi.pi").exists(),
        "the fetched tree is still the live arm: {text}"
    );
    assert!(
        !r4_registry_has_pi(&data),
        "no pi admission without consent: {text}"
    );
}

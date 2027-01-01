#![cfg(target_os = "linux")]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

use wefton_testkit::snapshot_tempdir::{SnapshotTempDir, snapshot_tempdir};

const MUSE: &str = "meta.muse";
const MUSE_SHIM: &[u8] = br#"#!/bin/sh
case "$*" in
  --version) echo "muse 1.4.14-R7309.1" ;;
  "exec --list-models") printf '%s\n' muse-spark-1.3 muse-wonder-1.0 ;;
  "model-profile show "*) printf 'model:  %s\neffort: %s\n' "$3" "$5" ;;
  exec\ --json*) printf '%s\n' '{"payload":{"kind":"run_terminal","terminal":"completed","model_id":"muse-spark-1.3","text":"Fixture turn completed."}}' ;;
  *) printf '%s\n' 'muse --json --disable-approval --yolo --trust-workspace --model --reasoning-effort --contributor-mode --session-id' '  --reasoning-effort <EFFORT>  Meta reasoning effort: low|medium|high' ;;
esac
"#;

struct Rig {
    root: tempfile::TempDir,
    data: SnapshotTempDir,
    bin: PathBuf,
    path: String,
    home: PathBuf,
    repo: PathBuf,
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn git(repo: &Path, args: &[&str]) {
    let status = wefton_testkit::git::command()
        .args(args)
        .current_dir(repo)
        .status()
        .expect("git must run");
    assert!(status.success(), "git {args:?} failed");
}

fn rig() -> Rig {
    let root = tempfile::tempdir().unwrap();
    let data = snapshot_tempdir();
    std::fs::set_permissions(data.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let bin = root.path().join("bin");
    let home = root.path().join("home");
    let repo = root.path().join("sample-repo");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-b", "main", "-q"]);
    std::fs::write(repo.join("README.md"), "# sample\n").unwrap();
    git(&repo, &["add", "README.md"]);
    git(
        &repo,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "initial",
        ],
    );
    // The host search path is fixed across the setup/resume sequence.
    // New fixture executables still appear in the leading bin directory.
    let mut path = bin.display().to_string();
    let host_path = filtered_host_path();
    if !host_path.is_empty() {
        path.push(':');
        path.push_str(&host_path);
    }
    Rig {
        path,
        root,
        data,
        bin,
        home,
        repo,
    }
}

fn plant_fetched_muse(data: &Path) -> (PathBuf, String) {
    let dir = data.join("runtimes/fetched/meta.muse").join(format!(
        "1.4.14-R7309.1-{}-{}",
        std::env::consts::OS,
        std::env::consts::ARCH
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("fetch-receipt.json"),
        r#"{"runtime_id":"meta.muse","version":"1.4.14-R7309.1","executable":"muse"}"#,
    )
    .unwrap();
    plant_muse(&dir)
}

fn plant_muse(dir: &Path) -> (PathBuf, String) {
    std::fs::create_dir_all(dir).unwrap();
    let p = dir.join("muse");
    std::fs::write(&p, MUSE_SHIM).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    let sha = sha256_hex(MUSE_SHIM);
    (p, sha)
}

fn plant_muse_login(home: &Path, data: &Path) {
    // Only wefton's own sign-in counts; the person's own
    // folder stays as a decoy that setup must ignore.
    let dir = home.join(".config/muse");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("auth.json"), b"{\"fixture\":true}").unwrap();
    std::fs::set_permissions(
        dir.join("auth.json"),
        std::fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    let logins = data.join("logins");
    let own = logins.join("meta.muse/muse");
    std::fs::create_dir_all(&own).unwrap();
    std::fs::set_permissions(&logins, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::set_permissions(
        logins.join("meta.muse"),
        std::fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    std::fs::set_permissions(&own, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(own.join("auth.json"), b"{\"fixture\":true}").unwrap();
    std::fs::set_permissions(
        own.join("auth.json"),
        std::fs::Permissions::from_mode(0o600),
    )
    .unwrap();
}

fn write_signed_list(root: &Path, muse_sha: Option<&str>) -> PathBuf {
    use base64::Engine as _;
    use wefton_contracts::runtime_list::document::{parse_document, render_document};
    let mut document = crate::harness::time_fmt::list_for_signing();
    document.sequence = 20;
    let mut fixture =
        parse_document(include_bytes!("fixtures/lnx_d47_muse_no_linux_floor.json")).unwrap();
    let mut muse = fixture.clis.pop().unwrap();
    if let Some(sha) = muse_sha {
        let version = &mut muse.versions[0];
        let mut platform = version.platforms[0].clone();
        platform.os = "linux".to_owned();
        platform.arch = std::env::consts::ARCH.to_owned();
        platform.manifest_sha256 = Some(sha.to_owned());
        platform.manifest_url = Some("https://example.invalid/muse-manifest.json".to_owned());
        platform.executable.sha256 = sha.to_owned();
        version.platforms.push(platform);
    }
    crate::harness::time_fmt::put_block(&mut document, muse);
    let payload = render_document(&document);
    let seed = [
        0x4c, 0xcd, 0x08, 0x9b, 0x28, 0xff, 0x96, 0xda, 0x9d, 0xb6, 0xc3, 0x46, 0xec, 0x11, 0x4e,
        0x0f, 0x5b, 0x8a, 0x31, 0x9f, 0x35, 0xab, 0xa6, 0x24, 0xda, 0x8c, 0xf6, 0xed, 0x4f, 0xb8,
        0xa6, 0xfb,
    ];
    let signer = ring::signature::Ed25519KeyPair::from_seed_unchecked(&seed).unwrap();
    let signature = signer.sign(&payload);
    let bytes = serde_json::to_vec(&serde_json::json!({
        "key_id": "lnx-d47-muse-fixture",
        "payload": base64::engine::general_purpose::STANDARD.encode(payload),
        "signature": base64::engine::general_purpose::STANDARD.encode(signature.as_ref()),
    }))
    .unwrap();
    let path = root.join("signed-list.json");
    std::fs::write(&path, bytes).unwrap();
    path
}

fn require_bwrap() {
    let ok = Command::new("bwrap")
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
        .is_ok_and(|s| s.success());
    assert!(ok, "real_iso requires a working bubblewrap sandbox");
}

fn filtered_host_path() -> String {
    let host_path = std::env::var_os("PATH").unwrap_or_default();
    let skip = ["codex", "grok", "copilot", "muse", "antigravity", "agy"];
    std::env::split_paths(&host_path)
        .filter(|dir| !skip.iter().any(|bin| dir.join(bin).exists()))
        .map(|dir| dir.to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join(":")
}

fn run_cmd(rig: &Rig, list: &Path, cwd: &Path, args: &[&str]) -> Output {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let connect = listener.local_addr().unwrap().to_string();
    let mut cmd = crate::harness::ext::wefton_command();
    cmd.env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("PATH", &rig.path)
        .env("HOME", &rig.home)
        .env("USER", "tester")
        .env("WEFTON_LANG", "en")
        .env("WEFTON_CANARY_CONNECT", &connect)
        .env("GIT_CEILING_DIRECTORIES", rig.root.path());
    cmd.env("WEFTON_TEST_NPM_FIXTURE", rig.root.path())
        .env("WEFTON_TEST_RUNTIME_LIST", "lnx-d47-muse-no-linux")
        .env(
            "WEFTON_RUNTIME_LIST_URL",
            format!("file://{}", list.display()),
        );
    cmd.args(args)
        .arg("--data-dir")
        .arg(rig.data.path())
        .current_dir(cwd)
        .stdin(std::process::Stdio::null());
    wefton_testkit::test_lang::pin_child_lang_after_clear(&mut cmd);
    let output = crate::harness::ext::run_command_timeout(&mut cmd, Duration::from_secs(180))
        .expect("bounded wefton command");
    drop(listener);
    output
}

fn open_test_store(data_dir: &Path, dir: PathBuf) -> wefton_storage::st_store::FileStore {
    let pin = wefton_storage::st_must_exist::pin_data_dir(data_dir).unwrap();
    wefton_storage::st_store::open_pinned_file_store(
        &pin,
        wefton_storage::st_store::FileStoreOptions {
            dir,
            lock_timeout: Duration::from_secs(5),
            max_cache_bytes: 1024 * 1024,
        },
    )
}

fn scoped(rig: &Rig, command: &str) -> String {
    format!(
        "{command} --data-dir {}",
        wefton_foundation::next_command::quote(rig.data.path().to_str().unwrap())
    )
}

fn last_json(output: &Output) -> serde_json::Value {
    if let Ok(value) = serde_json::from_slice(&output.stdout) {
        return value;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    text.lines()
        .rev()
        .find(|line| line.trim_start().starts_with('{'))
        .and_then(|line| serde_json::from_str(line).ok())
        .unwrap_or_else(|| {
            panic!(
                "no JSON on stdout: {text}\nstderr: {}",
                String::from_utf8_lossy(&output.stderr)
            )
        })
}

#[test]
fn firstsetup_operation_usage_errors_explain_both_languages() {
    let rig = rig();
    let list = rig.root.path().join("unused");
    for operation in ["suspend-effects", "resume-effects", "unadmit-runtime"] {
        let output = run_cmd(
            &rig,
            &list,
            &rig.repo,
            &["setup", "--operation", operation, "extra"],
        );
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{output:?}");
        assert!(
            error.contains("unexpected setup operation argument / 設定作業含有多餘的引數"),
            "{output:?}"
        );
    }
    let output = run_cmd(
        &rig,
        &list,
        &rig.repo,
        &["setup", "--operation", "unadmit-runtime"],
    );
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{output:?}");
    assert!(
        error.contains("unadmit-runtime requires --runtime / 取消執行環境核准時必須指定 --runtime"),
        "{output:?}"
    );
}

#[test]
fn real_iso_firstsetup_plain_setup_uses_fetched_copy_finishes_and_points_to_guide() {
    require_bwrap();
    let rig = rig();
    let (_, muse_sha) = plant_fetched_muse(rig.data.path());
    plant_muse_login(&rig.home, rig.data.path());
    let list = write_signed_list(rig.root.path(), Some(&muse_sha));

    // Plain `wefton setup --json`: NO --runtime, NO --runtime-binary, NO --actor,
    // NO --answers-file, NO --defaults, NO --confirm.
    let out = run_cmd(&rig, &list, &rig.repo, &["setup", "--json"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "plain setup must finish exit 0: stdout={}\nstderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let summary = String::from_utf8_lossy(&out.stderr);
    assert!(
        summary
            .contains("Enabled agent effects. Undo with wefton setup --operation suspend-effects"),
        "{summary}"
    );
    assert!(summary.contains("meta.muse: checked and admitted. Undo with wefton setup --operation unadmit-runtime --runtime meta.muse"), "{summary}");
    let json = last_json(&out);
    assert_eq!(json["ok"], true, "{json}");
    assert_eq!(json["ready"], true, "{json}");
    assert_eq!(json["guide"], "wefton guide", "{json}");
    assert_eq!(json["next"], scoped(&rig, "wefton guide"), "{json}");
    assert!(
        json["nextHint"]
            .as_str()
            .is_some_and(|s| s.contains("wefton guide")),
        "{json}"
    );

    // The downloaded runtime was recorded in context.json, and NO dead keys exist.
    let context: serde_json::Value =
        serde_json::from_slice(&std::fs::read(rig.data.path().join("context.json")).unwrap())
            .unwrap();
    let answers = context["answers"].as_object().expect("answers object");
    for dead in [
        "variant",
        "cliUpdates",
        "connectors",
        "provider",
        "keyEnv",
        "keyTarget",
    ] {
        assert!(
            !answers.contains_key(dead),
            "dead key {dead} must not be stored: {context}"
        );
    }
    let logins = answers["loginRuntimes"].as_array().expect("loginRuntimes");
    assert!(
        logins.iter().any(|v| v == MUSE),
        "muse admitted: {logins:?}"
    );
    // A fresh setup with defaults stays No: paid models need an explicit
    // named person, never a default.
    assert!(
        answers
            .get("allowApiKeyModels")
            .is_none_or(|value| value != "on"),
        "fresh defaults must stay No: {answers:?}"
    );

    // Status before any turn settled says not tried and points to
    // `wefton guide`: nothing demonstrated the sandbox or the sign-in yet.
    let status_json = run_cmd(&rig, &list, &rig.repo, &["status", "--json"]);
    assert!(status_json.status.success());
    let sj = last_json(&status_json);
    assert_eq!(sj["ready"], false, "{sj}");
    assert_eq!(
        sj["notTried"],
        serde_json::json!(["sandbox", "sign_in"]),
        "{sj}"
    );
    assert_eq!(sj["next"], scoped(&rig, "wefton guide"), "{sj}");
    let status_human = run_cmd(&rig, &list, &rig.repo, &["status", "--human"]);
    let sh = String::from_utf8_lossy(&status_human.stdout);
    assert!(sh.contains("Not tried yet"), "{sh}");
    assert!(sh.contains("wefton guide"), "{sh}");

    let project = {
        use wefton_foundation::core_error::JsonValue;
        use wefton_plugin_rules::manifest::{ManifestFormat, parse_manifest_text};
        use wefton_state_ports::store::StorePort;
        let store = open_test_store(rig.data.path(), rig.data.path().to_path_buf());
        // The Muse probe offers model IDs. Assign the top tier in the
        // fixture's catalog before testing the reviewer default.
        let tier = parse_manifest_text(
            r#"{"tier":"top","actor":"human:tester","changed_at":"2026-01-01T00:00:00.000Z","reason":"fixture capability","policy_revision":1,"event_id":"fixture-top"}"#,
            ManifestFormat::Json,
        )
        .unwrap();
        store
            .update("model-policy", "policy", None, &mut |row| {
                let Some(JsonValue::Array(entries)) = row.fields.get_mut("catalog") else {
                    panic!("setup did not store its model catalog");
                };
                let model = JsonValue::String("muse-wonder-1.0".into());
                let entry = entries
                    .iter_mut()
                    .find_map(|entry| match entry {
                        JsonValue::Object(row) if row.get("model") == Some(&model) => Some(row),
                        _ => None,
                    })
                    .expect("setup discovered the reviewer model");
                entry.insert("tier_override".into(), tier.clone());
                Ok(Some(row.clone()))
            })
            .unwrap();
        store.list("projects", &|_| true).unwrap()[0].id.clone()
    };
    for (role, model, effort) in [
        ("reviewer", "muse-wonder-1.0", Some("high")),
        ("worker", "vendor default (not told)", None),
    ] {
        let seat = run_cmd(
            &rig,
            &list,
            &rig.repo,
            &[
                "agent",
                "spawn",
                "--project",
                &project,
                "--runtime",
                MUSE,
                "--actor",
                "human:tester",
                "--name",
                role,
                "--role",
                role,
                "--seat",
            ],
        );
        assert!(seat.status.success(), "{seat:?}");
        let seat = last_json(&seat);
        assert_eq!(seat["model"], model, "{seat}");
        assert_eq!(seat["effort"], serde_json::json!(effort), "{seat}");
        assert_eq!(seat["source"]["model"], "default", "{seat}");
        assert_eq!(seat["source"]["effort"], "default", "{seat}");
    }

    // Use the installed commands for the first task and turn.
    let example = run_cmd(&rig, &list, &rig.repo, &["task", "create", "--example"]);
    assert!(example.status.success(), "{example:?}");
    let brief = rig.root.path().join("brief.md");
    std::fs::write(&brief, example.stdout).unwrap();
    let created = run_cmd(
        &rig,
        &list,
        &rig.repo,
        &[
            "task",
            "create",
            "--brief-file",
            brief.to_str().unwrap(),
            "--json",
            "--project",
            &project,
            "--actor",
            "human:tester",
        ],
    );
    assert!(created.status.success(), "{created:?}");
    let task = last_json(&created);
    let id = task["id"].as_str().or(task["taskId"].as_str()).unwrap();
    let turn = run_cmd(
        &rig,
        &list,
        &rig.repo,
        &[
            "agent",
            "ask",
            "--agent",
            "worker",
            "--from",
            "reviewer",
            "--task",
            id,
            "--run",
            "--project",
            &project,
            "--actor",
            "human:tester",
        ],
    );
    assert!(turn.status.success(), "{turn:?}");
    let result = last_json(&turn);
    assert_eq!(result["command"], "session", "{turn:?}");
    assert_eq!(result["subcommand"], "run", "{turn:?}");
    assert_eq!(result["exit_code"], 0, "{turn:?}");

    // Once a real task exists, status remains ready: true and clears `next`.
    let status_after = run_cmd(&rig, &list, &rig.repo, &["status", "--json"]);
    assert!(status_after.status.success());
    let sa = last_json(&status_after);
    assert_eq!(sa["ready"], true, "{sa}");
    assert!(
        sa.get("next").is_none() || sa["next"].is_null(),
        "next must clear once a task exists: {sa}"
    );
    let paused = run_cmd(
        &rig,
        &list,
        &rig.repo,
        &["setup", "--operation", "suspend-effects"],
    );
    assert!(paused.status.success(), "{paused:?}");
    use wefton_state_ports::store::StorePort;
    let store = open_test_store(rig.data.path(), rig.data.path().to_path_buf());
    assert_eq!(store.list("projects", &|_| true).unwrap().len(), 1);
    let authorization = store
        .get("effect-authorization", "current")
        .unwrap()
        .unwrap();
    assert_eq!(
        authorization.fields["suspended"],
        wefton_foundation::core_error::JsonValue::Bool(true)
    );
    let removed = run_cmd(
        &rig,
        &list,
        &rig.repo,
        &["setup", "--operation", "unadmit-runtime", "--runtime", MUSE],
    );
    assert!(removed.status.success(), "{removed:?}");
    let status = run_cmd(&rig, &list, &rig.repo, &["status", "--json"]);
    assert_eq!(last_json(&status)["ready"], false, "{status:?}");
}

#[test]
fn real_iso_firstsetup_unsigned_lists_login_command_then_resumes() {
    require_bwrap();
    let rig = rig();
    let (_, muse_sha) = plant_fetched_muse(rig.data.path());
    let list = write_signed_list(rig.root.path(), Some(&muse_sha));

    // Plain `wefton setup` (no --json) must read real admission rows and print the login command.
    let plain = run_cmd(&rig, &list, &rig.repo, &["setup"]);
    assert_eq!(
        plain.status.code(),
        Some(3),
        "plain unsigned exits 3: stdout={}\nstderr={}",
        String::from_utf8_lossy(&plain.stdout),
        String::from_utf8_lossy(&plain.stderr)
    );
    let plain_err = String::from_utf8_lossy(&plain.stderr);
    assert!(
        last_json(&plain)["next"] == scoped(&rig, "wefton login muse"),
        "plain setup must print copy-pasteable login command: {plain_err}"
    );
    assert!(
        !plain_err.contains("muse: not installed"),
        "plain setup must see downloaded Muse, not report it not installed: {plain_err}"
    );
    assert!(
        !plain_err.contains('<') && !plain_err.contains('>'),
        "plain stderr must not contain placeholders: {plain_err}"
    );

    let first = run_cmd(&rig, &list, &rig.repo, &["setup", "--json"]);
    assert_eq!(
        first.status.code(),
        Some(3),
        "unsigned exits 3: {}",
        String::from_utf8_lossy(&first.stdout)
    );
    let json = last_json(&first);
    assert_eq!(json["ready"], false, "{json}");
    let next = json["next"].as_str().unwrap_or("");
    assert_eq!(next, scoped(&rig, "wefton login muse"), "{json}");
    assert_eq!(
        json["steps"]
            .as_array()
            .unwrap()
            .iter()
            .find(|step| step["step"] == "models")
            .unwrap()["ok"],
        true,
        "setup syncs the catalogue for an admitted runtime while sign-in needs input: {json}"
    );
    assert!(!next.contains('<') && !next.contains('>'), "{next}");
    for v in json["vendors"].as_array().expect("vendors") {
        if let Some(cmd) = v["command"].as_str() {
            assert!(
                !cmd.contains('<') && !cmd.contains('>'),
                "placeholder in vendor cmd: {v}"
            );
        }
        let line = v["line"].as_str().unwrap_or("");
        assert!(
            !line.contains('<') && !line.contains('>'),
            "placeholder in vendor line: {v}"
        );
    }

    let models = run_cmd(
        &rig,
        &list,
        &rig.repo,
        &["models", "list", "--runtime", MUSE, "--json"],
    );
    assert!(models.status.success(), "{models:?}");
    assert!(
        String::from_utf8_lossy(&models.stdout).contains("muse-wonder-1.0"),
        "{models:?}"
    );

    // Now the person signs in to wefton's own store (`<data>/logins/meta.muse/muse/`)
    // and reruns plain `wefton setup --json`.
    let logins = rig.data.path().join("logins");
    let muse_dir = logins.join("meta.muse/muse");
    std::fs::create_dir_all(&muse_dir).unwrap();
    std::fs::set_permissions(&logins, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::set_permissions(
        logins.join("meta.muse"),
        std::fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    std::fs::set_permissions(&muse_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(muse_dir.join("auth.json"), b"{\"fixture\":true}").unwrap();
    std::fs::set_permissions(
        muse_dir.join("auth.json"),
        std::fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    let second = run_cmd(&rig, &list, &rig.repo, &["setup", "--json"]);
    assert_eq!(
        second.status.code(),
        Some(0),
        "resume finishes exit 0: stdout={}\nstderr={}",
        String::from_utf8_lossy(&second.stdout),
        String::from_utf8_lossy(&second.stderr)
    );
    let j2 = last_json(&second);
    assert_eq!(j2["ready"], true, "{j2}");
    assert_eq!(j2["next"], scoped(&rig, "wefton guide"), "{j2}");
}

#[test]
fn firstsetup_no_placeholders_when_no_runtime_installed() {
    let rig = rig();
    let list = write_signed_list(rig.root.path(), None);
    let out = run_cmd(&rig, &list, &rig.repo, &["setup", "--json"]);
    let code = out.status.code();
    // Exit 3 when bubblewrap is available and only runtimes are missing;
    // exit 1 on hosts without bubblewrap (sandbox fails before signin).
    assert!(
        matches!(code, Some(1) | Some(3)),
        "unexpected exit {code:?}: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let json = last_json(&out);
    if code == Some(3) {
        assert_eq!(json["ready"], false, "{json}");
    }
    let next = json["next"].as_str().unwrap_or("");
    assert!(
        !next.is_empty() && !next.contains('<') && !next.contains('>'),
        "{json}"
    );
    let vendors = json["vendors"].as_array().expect("vendors");
    assert!(
        vendors.is_empty(),
        "unchosen programs must not be reported: {vendors:?}"
    );
}

#[test]
fn real_iso_firstsetup_answer_walker_and_dead_keys_rejected() {
    require_bwrap();
    let rig = rig();
    let (_, muse_sha) = plant_fetched_muse(rig.data.path());
    plant_muse_login(&rig.home, rig.data.path());
    let list = write_signed_list(rig.root.path(), Some(&muse_sha));

    // Bad files must never fall through to a default or partial setup.
    let bad = rig.root.path().join("broken-answers.json");
    for contents in [None, Some("{")] {
        if let Some(contents) = contents {
            std::fs::write(&bad, contents).unwrap();
        }
        let out = run_cmd(
            &rig,
            &list,
            &rig.repo,
            &[
                "setup",
                "--answers-file",
                bad.to_str().unwrap(),
                "--defaults",
                "--confirm",
                "--runtime",
                MUSE,
                "--review",
                "t3-only",
                "--json",
            ],
        );
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(text.contains("answers"), "{text}");
        assert!(!rig.data.path().join("context.json").exists());
    }

    // Every dead key is refused when passed via --answers-file.
    for dead in [
        "cliUpdates",
        "connectors",
        "provider",
        "keyEnv",
        "keyTarget",
    ] {
        let bad = rig.root.path().join(format!("bad-{dead}.json"));
        std::fs::write(
            &bad,
            serde_json::json!({
                "useDefaults": true,
                dead: "on"
            })
            .to_string(),
        )
        .unwrap();
        let out = run_cmd(
            &rig,
            &list,
            &rig.repo,
            &[
                "setup",
                "--answers-file",
                bad.to_str().unwrap(),
                "--confirm",
                "--json",
            ],
        );
        assert_eq!(
            out.status.code(),
            Some(2),
            "dead key {dead} must be refused: {}",
            String::from_utf8_lossy(&out.stdout)
        );
    }

    // Complete answers file exercising every reader-backed answer.
    let answers_path = rig.root.path().join("all-answers.json");
    std::fs::write(
        &answers_path,
        serde_json::json!({
            "useDefaults": true,
            "environmentReady": true,
            "skillsTarget": "skip",
            "loginRuntimes": [MUSE],
            "runtime": MUSE,
            "review": "t3-only",
            "variant": "browser",
            "allowApiKeyModels": "on",
            "runtimeOptions": {
                MUSE: { "fast_mode": "on" }
            }
        })
        .to_string(),
    )
    .unwrap();
    // Turning paid models on needs a named person, like every person-only
    // command: no actor or an agent is refused with the command for her.
    for probe in [
        vec![
            "setup",
            "--answers-file",
            answers_path.to_str().unwrap(),
            "--confirm",
            "--json",
        ],
        vec![
            "setup",
            "--answers-file",
            answers_path.to_str().unwrap(),
            "--confirm",
            "--json",
            "--actor",
            "agent:lead",
        ],
    ] {
        let refused = run_cmd(&rig, &list, &rig.repo, &probe);
        let shown = format!(
            "{}{}",
            String::from_utf8_lossy(&refused.stdout),
            String::from_utf8_lossy(&refused.stderr)
        );
        assert_eq!(refused.status.code(), Some(2), "{shown}");
        assert!(
            shown.contains("allowApiKeyModels") && shown.contains("--actor human:<name>"),
            "{shown}"
        );
    }
    assert!(
        !rig.data.path().join("context.json").exists(),
        "a refused opt-in writes nothing"
    );
    // Watching access as well as open prevents adjacent opens from being
    // coalesced. This includes the model and platform reporting steps.
    use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};
    let watcher = inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC).unwrap();
    inotify::add_watch(
        &watcher,
        &answers_path,
        WatchFlags::OPEN | WatchFlags::ACCESS,
    )
    .unwrap();
    let out = run_cmd(
        &rig,
        &list,
        &rig.repo,
        &[
            "setup",
            "--answers-file",
            answers_path.to_str().unwrap(),
            "--confirm",
            "--json",
            "--actor",
            "human:tester",
        ],
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "setup with all valid answers: stdout={}\nstderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    let mut buffer = [std::mem::MaybeUninit::uninit(); 512];
    let mut events = inotify::Reader::new(watcher, &mut buffer);
    let opens = std::iter::from_fn(|| events.next().ok().map(|event| event.events()))
        .take(32)
        .filter(|event| *event == ReadFlags::OPEN)
        .count();
    assert_eq!(
        opens, 1,
        "the installed setup must open the answers file once"
    );

    // Walk EVERY key stored in context.json["answers"] and verify it is in the reader-backed set.
    let context: serde_json::Value =
        serde_json::from_slice(&std::fs::read(rig.data.path().join("context.json")).unwrap())
            .unwrap();
    let saved = context["answers"].as_object().expect("answers object");
    const READER_BACKED: &[&str] = &[
        "reviewMode",
        "dataDir",
        "confirmedDataDir",
        "runtime",
        "sandbox",
        "skillsTarget",
        "allowApiKeyModels",
        "confirm",
        "useDefaults",
        "environmentReady",
        "skillsConfirmed",
        "skillsOverwrite",
        "loginRuntimes",
        "runtimeOptions",
    ];
    for key in saved.keys() {
        assert!(
            READER_BACKED.contains(&key.as_str()),
            "saved answer `{key}` has no registered reader"
        );
    }
    assert_eq!(saved["reviewMode"], "t3-only");
    assert!(!saved.contains_key("variant"));
    assert_eq!(saved["allowApiKeyModels"], "on");
    assert_eq!(saved["runtimeOptions"][MUSE]["fast_mode"], "on");

    // Resume drops retired answers from a context that had them stored.
    let mut stale = context.clone();
    for key in [
        "provider",
        "keyEnv",
        "keyTarget",
        "variant",
        "cliUpdates",
        "connectors",
    ] {
        stale["answers"][key] = true.into();
    }
    let file = rig.data.path().join("context.json");
    std::fs::write(&file, stale.to_string()).unwrap();
    let resumed = run_cmd(&rig, &list, &rig.repo, &["setup", "--json"]);
    assert!(resumed.status.success(), "{resumed:?}");
    let stored: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    for key in [
        "provider",
        "keyEnv",
        "keyTarget",
        "variant",
        "cliUpdates",
        "connectors",
    ] {
        assert!(
            stored["answers"].get(key).is_none(),
            "{key} survived: {stored}"
        );
    }

    // Project review has its own setting. Paid-model consent is read from setup on use.
    use wefton_state_ports::store::StorePort;
    let store = open_test_store(rig.data.path(), rig.data.path().to_path_buf());
    let projects = store.list("projects", &|_| true).unwrap();
    assert_eq!(projects.len(), 1, "setup opened the project");
    let policy = &projects[0].fields["policy"];
    let effective = wefton_mods::effective_review(policy);
    assert_eq!(effective.mode, "t3-only");
    let wefton_foundation::core_error::JsonValue::Object(pmap) = policy else {
        panic!("policy must be object");
    };
    let allow = pmap
        .get("limits")
        .and_then(|v| match v {
            wefton_foundation::core_error::JsonValue::Object(m) => m.get("routing"),
            _ => None,
        })
        .and_then(|v| match v {
            wefton_foundation::core_error::JsonValue::Object(m) => m.get("allow_api_key_models"),
            _ => None,
        });
    assert_eq!(allow, None);

    // No stored variant is read: with the machine's programs present the
    // launch is allowed whatever setup stored.
    let decision = wefton_isolation_backends::desktop_launch::plan_for_with(
        rig.data.path(),
        "worker",
        "rw",
        true,
        Path::new("/bin/true"),
        |_| true,
    );
    assert_eq!(
        (decision.plan, decision.reason),
        (
            wefton_isolation_backends::desktop_launch::DesktopLaunch::Enabled,
            "desktop_allowed"
        ),
        "desktop_launch must decide from the machine, not answers.variant: {decision:?}"
    );

    // Revoke the earlier opt-in through setup. Even this already-open
    // project must stop before looking up a provider.
    std::fs::write(
        &answers_path,
        serde_json::json!({
            "useDefaults": true,
            "environmentReady": true,
            "skillsTarget": "skip",
            "loginRuntimes": [MUSE],
            "runtime": MUSE,
            "allowApiKeyModels": "off",
        })
        .to_string(),
    )
    .unwrap();
    let revoked = run_cmd(
        &rig,
        &list,
        &rig.repo,
        &[
            "setup",
            "--answers-file",
            answers_path.to_str().unwrap(),
            "--confirm",
            "--json",
        ],
    );
    assert!(revoked.status.success(), "{revoked:?}");
    let denied = run_cmd(
        &rig,
        &list,
        &rig.repo,
        &[
            "api-route",
            "check",
            "--provider",
            "missing",
            "--project",
            &projects[0].id,
            "--actor",
            "human:test",
        ],
    );
    assert!(
        !denied.status.success()
            && String::from_utf8_lossy(&denied.stderr).contains("choose Pi in setup"),
        "{denied:?}"
    );
}

#[test]
fn firstsetup_code_index_lock_skips_mount_without_blocking() {
    use wefton_code_index::generations::RepoIndexPaths;
    use wefton_code_index::lock_lease::RepoLock;
    use wefton_code_index::structure::NoGrammarsExtractor;

    let rig = rig();
    let paths = RepoIndexPaths::new(rig.data.path(), "proj-bg").unwrap();
    assert!(!RepoLock::is_locked(&paths));
    let held = RepoLock::acquire(&paths, "background-build").unwrap();
    assert!(RepoLock::is_locked(&paths));

    let state = wefton_testkit::FakeStatePorts::new();
    let req = crate::harness::code_index_space::make_spawn_request(
        rig.data.path(),
        &rig.repo,
        "proj-bg",
        "worker",
        "worker-1",
        vec![],
        "cancel-1",
    );
    let start = std::time::Instant::now();
    let mount = wefton::code_index_triggers::prepare_space_code_index_mount_with(
        &state,
        &req,
        &NoGrammarsExtractor,
    );
    assert!(
        mount.is_none(),
        "must launch without mount while background build holds lock"
    );
    assert!(
        start.elapsed() < Duration::from_secs(60),
        "must not block behind lock"
    );
    drop(held);
    assert!(!RepoLock::is_locked(&paths));
}

#[test]
fn firstsetup_guide_takes_data_dir_and_setup_refuses_in_sandbox() {
    let rig = rig();
    let list = write_signed_list(rig.root.path(), None);
    let guide = run_cmd(&rig, &list, &rig.repo, &["guide"]);
    assert!(guide.status.success(), "{guide:?}");
    assert!(String::from_utf8_lossy(&guide.stdout).contains("Wefton leader guide"));
    let blocked = crate::harness::ext::wefton_command()
        .env("WEFTON_SANDBOX", "1")
        .env("WEFTON_LANG", "en")
        .args(["setup", "--defaults", "--confirm", "--data-dir"])
        .arg(rig.root.path().join("must-not-exist"))
        .output()
        .unwrap();
    assert!(!blocked.status.success(), "{blocked:?}");
    assert!(
        String::from_utf8_lossy(&blocked.stderr)
            .contains("Run wefton setup from a terminal outside the sandbox.")
    );
    assert!(!rig.root.path().join("must-not-exist").exists());
}

#[test]
fn real_iso_firstsetup_explicit_runtime_binary_can_finish_with_defaults() {
    require_bwrap();
    let rig = rig();
    let (muse, hash) = plant_muse(&rig.bin);
    plant_muse_login(&rig.home, rig.data.path());
    let list = write_signed_list(rig.root.path(), Some(&hash));
    let out = run_cmd(
        &rig,
        &list,
        &rig.repo,
        &[
            "setup",
            "--runtime",
            MUSE,
            "--runtime-binary",
            muse.to_str().unwrap(),
            "--defaults",
            "--confirm",
            "--json",
        ],
    );
    assert!(
        out.status.success(),
        "{} {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(last_json(&out)["ready"], true);
    let refused = run_cmd(&rig, &list, &rig.repo, &["setup", "--use-defaults"]);
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
}

#[test]
fn real_iso_firstsetup_offline_muse_names_the_list_and_rerun() {
    require_bwrap();
    let rig = rig();
    let (muse, _) = plant_muse(&rig.bin);
    let missing_list = rig.root.path().join("missing-list");
    let out = run_cmd(
        &rig,
        &missing_list,
        &rig.repo,
        &[
            "setup",
            "--runtime",
            MUSE,
            "--runtime-binary",
            muse.to_str().unwrap(),
            "--json",
        ],
    );
    assert_eq!(out.status.code(), Some(3), "{out:?}");
    let json = last_json(&out);
    assert_eq!(
        json["next"],
        scoped(&rig, "wefton setup --runtime meta.muse"),
        "{json}"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        json["vendors"].as_array().unwrap().iter().any(|v| v["line"]
            .as_str()
            .unwrap()
            .contains("Muse needs a signed runtime list")),
        "{stderr}"
    );
}

/// Host `PATH` entries without the vendors' programs and without any
/// folder holding an executable `bwrap`.
fn path_without_bwrap() -> String {
    let host_path = std::env::var_os("PATH").unwrap_or_default();
    let skip = ["codex", "grok", "copilot", "muse", "antigravity", "agy"];
    std::env::split_paths(&host_path)
        .filter(|dir| {
            !skip.iter().any(|bin| dir.join(bin).exists()) && {
                use std::os::unix::fs::PermissionsExt;
                !dir.join("bwrap")
                    .metadata()
                    .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
            }
        })
        .map(|dir| dir.to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join(":")
}

#[test]
fn firstsetup_setup_without_bubblewrap_names_it() {
    // Without bubblewrap `setup` names it as `doctor` does, instead of
    // failing the sandbox write opaquely. Deterministic on any host:
    // the child PATH holds no bwrap whatever the host has.
    let rig = rig();
    let list = write_signed_list(rig.root.path(), None);
    let mut path = rig.bin.display().to_string();
    let host_path = path_without_bwrap();
    if !host_path.is_empty() {
        path.push(':');
        path.push_str(&host_path);
    }
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let connect = listener.local_addr().unwrap().to_string();
    let mut cmd = crate::harness::ext::wefton_command();
    cmd.env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("PATH", &path)
        .env("HOME", &rig.home)
        .env("USER", "tester")
        .env("WEFTON_LANG", "en")
        .env("WEFTON_CANARY_CONNECT", &connect)
        .env("GIT_CEILING_DIRECTORIES", rig.root.path());
    cmd.env("WEFTON_TEST_NPM_FIXTURE", rig.root.path())
        .env("WEFTON_TEST_RUNTIME_LIST", "lnx-d47-muse-no-linux")
        .env(
            "WEFTON_RUNTIME_LIST_URL",
            format!("file://{}", list.display()),
        );
    cmd.args(["setup"])
        .arg("--data-dir")
        .arg(rig.data.path())
        .current_dir(&rig.repo)
        .stdin(std::process::Stdio::null());
    let output = crate::harness::ext::run_command_timeout(&mut cmd, Duration::from_secs(180))
        .expect("bounded wefton command");
    drop(listener);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !output.status.success(),
        "setup without bubblewrap fails: {stderr}"
    );
    // No terminal here, so the human screen (with doctor's line, proven
    // by finish_line_sandbox_without_bubblewrap_names_it) is JSON: the
    // sandbox step carries the bwrap fault instead of the opaque write
    // failure.
    assert!(
        stdout.contains("PATH has no bwrap"),
        "the sandbox step carries the bwrap fault: {stdout}"
    );
    assert!(
        !stderr.contains("The sandbox configuration could not be written.")
            && !stdout.contains("The sandbox configuration could not be written."),
        "no opaque sandbox failure stays: {stderr} {stdout}"
    );
}

#[test]
fn real_iso_firstsetup_foreign_codex_on_path_is_ignored() {
    // Fault 2 (a Codex of Windows seen through the WSL path): with
    // nothing fetched, a foreign `codex` on PATH that fails is neither
    // run nor reported. Setup says no coding program is installed; it
    // never says a check failed.
    require_bwrap();
    let rig = rig();
    let list = write_signed_list(rig.root.path(), None);
    // The foreign program: reached, it would fail loudly and leave a mark.
    let marker = rig.bin.join("foreign-codex-ran");
    std::fs::write(
        rig.bin.join("codex"),
        format!(
            "#!/bin/sh\ntouch {}\necho foreign-codex-reached >&2\nexit 1\n",
            marker.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(
        rig.bin.join("codex"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    let out = run_cmd(&rig, &list, &rig.repo, &["setup"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        !out.status.success(),
        "setup without a program fails: {stderr}"
    );
    // No terminal here, so the human screen is JSON: the next action
    // fetches a program instead of reporting a failed check.
    assert!(
        stdout.contains("setup fetch --runtime openai.codex"),
        "setup reports no program, not a failed check: {stdout}"
    );
    assert!(
        !stderr.contains("failed verification") && !stdout.contains("failed verification"),
        "the foreign program is never checked: {stderr} {stdout}"
    );
    assert!(
        !stderr.contains("foreign-codex-reached"),
        "the foreign program is never run: {stderr}"
    );
    assert!(
        !marker.exists(),
        "the foreign program left no mark: it never ran"
    );
}

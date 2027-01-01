#![cfg(target_os = "linux")]

#[path = "support/sandbox_test_support.rs"]
mod sandbox_test_support;

use crate::harness::sandbox_skip::*;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use wefton_state_ports::audit::AuditPort;

const TIMEOUT: Duration = Duration::from_secs(120);
const PIPE_GRACE: Duration = Duration::from_secs(15);
const TERM_GRACE: Duration = Duration::from_secs(2);
const EXIT_LINGER: Duration = Duration::from_secs(1);
const POLL: Duration = Duration::from_millis(20);

#[allow(unsafe_code)]
fn signal_group(pgid: u32, signal: libc::c_int) {
    // SAFETY: kill(2) with a signal number and a negative pid only signals that group; no memory effects.
    let _ = unsafe { libc::kill(-(pgid as libc::pid_t), signal) };
}

fn drain_to<R>(mut pipe: R, into: Arc<Mutex<Vec<u8>>>) -> std::thread::JoinHandle<()>
where
    R: std::io::Read + Send + 'static,
{
    std::thread::spawn(move || {
        let mut chunk = [0u8; 8192];
        loop {
            match pipe.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    if let Ok(mut buf) = into.lock() {
                        buf.extend_from_slice(&chunk[..n]);
                    }
                }
                Err(_) => break,
            }
        }
    })
}

fn join_grace(handle: std::thread::JoinHandle<()>, grace: Duration) {
    let end = Instant::now() + grace;
    while !handle.is_finished() {
        if Instant::now() >= end {
            return;
        }
        std::thread::sleep(POLL);
    }
    let _ = handle.join();
}

fn collected(into: &Arc<Mutex<Vec<u8>>>) -> Vec<u8> {
    into.try_lock().map(|buf| buf.clone()).unwrap_or_default()
}

fn run_with_timeout(mut command: Command, label: &str, timeout: Duration) -> Output {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = wefton_process::test_guard::ChildGuard::spawn(&mut command)
        .unwrap_or_else(|error| panic!("{label}: failed to spawn: {error}"));
    let pgid = child.id();
    let stdout_buf = Arc::new(Mutex::new(Vec::<u8>::new()));
    let stderr_buf = Arc::new(Mutex::new(Vec::<u8>::new()));
    let stdout_reader = drain_to(
        child.take_stdout().expect("stdout was piped"),
        Arc::clone(&stdout_buf),
    );
    let stderr_reader = drain_to(
        child.take_stderr().expect("stderr was piped"),
        Arc::clone(&stderr_buf),
    );
    let deadline = Instant::now() + timeout;
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(POLL),
            Ok(None) => {
                timed_out = true;
                signal_group(pgid, libc::SIGTERM);
                let term_end = Instant::now() + TERM_GRACE;
                break loop {
                    match child.try_wait() {
                        Ok(Some(status)) => break status,
                        Ok(None) if Instant::now() < term_end => std::thread::sleep(POLL),
                        Ok(None) => {
                            signal_group(pgid, libc::SIGKILL);
                            break child.wait().unwrap_or_else(|error| {
                                panic!("{label}: failed to reap: {error}")
                            });
                        }
                        Err(error) => panic!("{label}: failed to wait: {error}"),
                    }
                };
            }
            Err(error) => panic!("{label}: failed to wait: {error}"),
        }
    };
    if !timed_out {
        readers_settled(&stdout_reader, &stderr_reader, EXIT_LINGER);
        if !(stdout_reader.is_finished() && stderr_reader.is_finished()) {
            signal_group(pgid, libc::SIGTERM);
            readers_settled(&stdout_reader, &stderr_reader, TERM_GRACE);
            signal_group(pgid, libc::SIGKILL);
        }
    }
    join_grace(stdout_reader, TERM_GRACE);
    join_grace(stderr_reader, TERM_GRACE);
    let output = Output {
        status,
        stdout: collected(&stdout_buf),
        stderr: collected(&stderr_buf),
    };
    if timed_out {
        panic!(
            "{label}: timed out after {timeout:?}; killed process group {pgid}; partial stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    output
}

fn readers_settled(
    stdout_reader: &std::thread::JoinHandle<()>,
    stderr_reader: &std::thread::JoinHandle<()>,
    grace: Duration,
) {
    let end = Instant::now() + grace;
    while !(stdout_reader.is_finished() && stderr_reader.is_finished()) {
        if Instant::now() >= end {
            return;
        }
        std::thread::sleep(POLL);
    }
}

fn run(command: Command, label: &str) -> Output {
    run_with_timeout(command, label, TIMEOUT)
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn git(dir: &Path, args: &[&str]) -> String {
    let mut command = wefton_testkit::git::command();
    command
        .current_dir(dir)
        .args(["-c", "user.name=T", "-c", "user.email=t@example.com"])
        .args(args);
    let output = run(command, "git");
    assert!(output.status.success(), "git {args:?}: {}", stderr(&output));
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

struct Fixture {
    _guard: tempfile::TempDir,
    repo: PathBuf,
    data: PathBuf,
}

fn fixture() -> Fixture {
    use std::os::unix::fs::PermissionsExt;
    let guard = tempfile::tempdir().unwrap();
    let root = guard.path().canonicalize().unwrap();
    let repo = root.join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    std::fs::write(repo.join("one.txt"), "one").unwrap();
    git(&repo, &["add", "one.txt"]);
    git(&repo, &["commit", "-qm", "one"]);
    let data = root.join("data");
    std::fs::create_dir(&data).unwrap();
    let bin = root.join("bin");
    std::fs::create_dir(&bin).unwrap();
    for name in ["podman", "bwrap"] {
        let path = bin.join(name);
        wefton_testkit::exec_fixture::write_executable(&path, b"#!/bin/sh\nexit 0\n", 0o755)
            .unwrap();
    }
    let mut init = wefton_testkit::command_from(std::env::current_exe().unwrap());
    init.current_dir(&repo)
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .args([
            "--exact",
            "n01_project_limits_cli::sandbox_test_support::run",
            "--nocapture",
        ])
        .env("WEFTON_TEST_SANDBOX_ACTOR", "human:test")
        .env("WEFTON_TEST_SANDBOX_DATA", &data);
    let init = run(init, "sandbox init");
    assert!(init.status.success(), "{}", stderr(&init));
    let roots = data.join("sandbox/approved-roots.json");
    std::fs::write(
        &roots,
        serde_json::json!({"write": [root.to_str().unwrap()]}).to_string(),
    )
    .unwrap();
    std::fs::set_permissions(&roots, std::fs::Permissions::from_mode(0o600)).unwrap();
    Fixture {
        _guard: guard,
        repo,
        data,
    }
}

fn open_project(fixture: &Fixture) -> String {
    let mut command = crate::harness::ext::wefton_command();
    command
        .current_dir(&fixture.repo)
        .env("WEFTON_ACTOR", "human:test")
        .env("WEFTON_DATA_DIR", &fixture.data)
        .env_remove("WEFTON_AGENT_ID")
        .args(["project", "open"]);
    let open = run(command, "wefton project open");
    assert!(open.status.success(), "{}", stderr(&open));
    let report: serde_json::Value = serde_json::from_slice(&open.stdout).unwrap();
    assert_eq!(report["name"], "repo");
    assert_eq!(report["reused"], false);
    report["id"].as_str().unwrap().to_owned()
}

fn run_limits(fixture: &Fixture, args: &[&str]) -> Output {
    let mut command = crate::harness::ext::wefton_command();
    command.args(args).arg("--data-dir").arg(&fixture.data);
    run(command, "wefton project limits")
}

fn run_limits_lang(fixture: &Fixture, lang: &str, args: &[&str]) -> Output {
    let mut command = crate::harness::ext::wefton_command();
    command
        .env("WEFTON_LANG", lang)
        .args(args)
        .arg("--data-dir")
        .arg(&fixture.data);
    run(command, "wefton project limits")
}

fn has_chinese(text: &str) -> bool {
    text.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
}

fn limits_events(data: &Path) -> Vec<(String, wefton_foundation::core_error::JsonValue)> {
    let audit = wefton_storage::st_audit_log::open_audit_log(
        wefton_storage::st_audit_log::AuditLogOptions {
            file: data.join("audit.log"),
            lock_timeout: Duration::from_secs(10),
            max_segment_bytes: 5_000_000,
        },
    );
    audit
        .read_since(0, &mut |_| {})
        .unwrap()
        .into_iter()
        .filter(|record| record.action == "policy.limits_set")
        .map(|record| (record.actor, record.data))
        .collect()
}

#[test]
fn project_limits_help_names_review_start_retry_default() {
    let mut command = crate::harness::ext::wefton_command();
    println!(
        "tested wefton executable: {}",
        Path::new(command.get_program()).display()
    );
    command.args(["project", "limits", "set", "--help"]);
    let output = run(command, "wefton project limits set --help");
    assert!(output.status.success(), "{}", stderr(&output));
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("review.start_retry_s"), "{text}");
    assert!(text.contains("default 60 seconds"), "{text}");
    assert!(text.contains("預設 60 秒"), "{text}");
}

#[test]
fn real_iso_project_limits_set_then_show_audits_once() {
    if skip_unmapped_root() {
        return;
    }
    let fixture = fixture();
    let project = open_project(&fixture);
    let set = run_limits(
        &fixture,
        &[
            "project",
            "limits",
            "set",
            "retention.run_log_days=30",
            "--project",
            &project,
            "--actor",
            "human:test",
        ],
    );
    assert!(set.status.success(), "{}", stderr(&set));
    let set_report: serde_json::Value = serde_json::from_slice(&set.stdout).unwrap();
    assert_eq!(set_report["retention"]["run_log_days"], 30);
    let show = run_limits(
        &fixture,
        &["project", "limits", "show", "--project", &project],
    );
    assert!(show.status.success(), "{}", stderr(&show));
    let show_report: serde_json::Value = serde_json::from_slice(&show.stdout).unwrap();
    assert_eq!(show_report["retention"]["run_log_days"], 30);
    let events = limits_events(&fixture.data);
    assert_eq!(events.len(), 1, "one policy.limits_set event");
    assert_eq!(events[0].0, "human:test");
}

#[test]
fn run_returns_without_waiting_for_inherited_pipes() {
    let mut command = Command::new("sh");
    command.args(["-c", "sleep 30 & exit 0"]);
    let timeout = Duration::from_secs(2);
    let start = Instant::now();
    let output = run_with_timeout(command, "pipe probe", timeout);
    let elapsed = start.elapsed();
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(
        elapsed < timeout + PIPE_GRACE,
        "pipe probe took {elapsed:?}, bound {:?}",
        timeout + PIPE_GRACE
    );
    eprintln!("pipe probe returned after {elapsed:?}");
}

#[test]
fn zzz_p0_zero_children() {
    wefton_process::test_guard::assert_no_leftover_children();
}

#[test]
fn real_iso_limits_refusal_speaks_both_languages() {
    // A refused limit value is told truly at the real command, in English
    // and in Traditional Chinese: the whole-number shape and one bespoke
    // shape, through `wefton project limits set`.
    if skip_unmapped_root() {
        return;
    }
    let fixture = fixture();
    let project = open_project(&fixture);
    let set = |lang: &str, value: &str| {
        run_limits_lang(
            &fixture,
            lang,
            &[
                "project",
                "limits",
                "set",
                value,
                "--project",
                &project,
                "--actor",
                "human:test",
            ],
        )
    };
    let bad_en = set("en", "review.start_retry_s=0");
    assert!(!bad_en.status.success(), "{}", stderr(&bad_en));
    assert!(
        stderr(&bad_en)
            .contains("policy.limits.review.start_retry_s must be a whole number from 1 to 3600"),
        "{}",
        stderr(&bad_en)
    );
    let bad_zh = set("zh-TW", "review.start_retry_s=0");
    assert!(!bad_zh.status.success(), "{}", stderr(&bad_zh));
    assert!(
        stderr(&bad_zh).contains("policy.limits.review.start_retry_s 必須是 1 到 3600 的整數"),
        "{}",
        stderr(&bad_zh)
    );
    let fraction = set("zh-TW", "heartbeat_s=3.5");
    assert!(!fraction.status.success(), "{}", stderr(&fraction));
    let hint = stderr(&fraction);
    assert_eq!(hint.matches("（請寫 3，不要寫 3.5）").count(), 1, "{hint}");
    assert!(!hint.contains("write 3, not 3.5"), "{hint}");
    let bespoke_zh = set("zh-TW", "review.copy_max_bytes=0");
    assert!(!bespoke_zh.status.success(), "{}", stderr(&bespoke_zh));
    let text = stderr(&bespoke_zh);
    assert!(
        text.contains("policy.limits.review.copy_max_bytes")
            && has_chinese(&text)
            && !text.contains("must be a positive safe integer"),
        "{text}"
    );
}

fn show_setting(fixture: &Fixture, project: &str, key: &str) -> serde_json::Value {
    let show = run_limits(
        fixture,
        &["settings", "show", "--json", "--project", project],
    );
    assert!(show.status.success(), "{}", stderr(&show));
    let report: serde_json::Value = serde_json::from_slice(&show.stdout).unwrap();
    report["settings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["key"] == key)
        .cloned()
        .unwrap()
}

#[test]
fn real_iso_checkgap_retired_usage_settings_cannot_be_saved() {
    if skip_unmapped_root() {
        return;
    }
    let fixture = fixture();
    let project = open_project(&fixture);
    for word in [
        "usage.idle_reminder.enabled=true",
        "usage.reset_countdown_hours=3",
        r#"usage={"idle_reminder":{"enabled":true}}"#,
    ] {
        let result = run_limits(
            &fixture,
            &[
                "project",
                "limits",
                "set",
                word,
                "--actor",
                "human:test",
                "--project",
                &project,
            ],
        );
        assert!(
            !result.status.success() && stderr(&result).contains("usage."),
            "{result:?}"
        );
    }
    assert!(limits_events(&fixture.data).is_empty());
}

#[test]
fn real_iso_review_off_warning_follows_only_the_applied_mode() {
    if skip_unmapped_root() {
        return;
    }
    let fixture = fixture();
    let project = open_project(&fixture);
    let change = |args: &[&str]| {
        let mut args = args.to_vec();
        args.extend(["--project", &project, "--actor", "human:test"]);
        let output = run_limits(&fixture, &args);
        assert!(output.status.success(), "{}", stderr(&output));
        String::from_utf8(output.stdout).unwrap()
    };
    let warning = "delivered without review";
    let diversity = change(&["settings", "set", "review.diversity", "off"]);
    assert!(!diversity.contains(warning), "{diversity}");
    let standard = change(&[
        "project",
        "limits",
        "set",
        "review.mode=off",
        "review.mode=standard",
    ]);
    let report: serde_json::Value = serde_json::from_str(&standard).unwrap();
    assert_eq!(report["reviewMode"], "standard");
    assert!(!standard.contains(warning), "{standard}");
    let off = change(&["settings", "set", "review.mode", "off"]);
    assert_eq!(off.matches(warning).count(), 1, "{off}");
    let output = run_limits(&fixture, &["status", "--json"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["reviewOff"], serde_json::json!([project]));
    let review = &report["projectSettings"][&project]["review"];
    assert_eq!(review["mode"], "off");
    assert_eq!(review["diversity"], "off");
    let status = || {
        let output = run_limits(&fixture, &["status", "--human"]);
        assert!(output.status.success(), "{}", stderr(&output));
        String::from_utf8(output.stdout).unwrap()
    };
    let text = status();
    for mode in ["review off", "review.diversity off"] {
        assert!(
            text.lines().take(5).any(|line| line.contains(&project)
                && line.contains(mode)
                && line.contains("human:test")
                && line.contains("since")),
            "{text}"
        );
    }
    change(&["settings", "set", "review.mode", "standard"]);
    let text = status();
    assert!(!text.contains("review off since"), "{text}");
    assert!(text.contains("review.diversity off since"), "{text}");
    let file = fixture.repo.join("empty.json");
    std::fs::write(&file, "{}").unwrap();
    change(&["project", "checks", "set", "--file", file.to_str().unwrap()]);
    let text = status();
    assert!(
        text.lines().any(|line| line.contains(&project)
            && line.contains("checks set")
            && line.contains("human:test")),
        "{text}"
    );
}

#[test]
fn real_iso_settings_show_set_and_models_list_through_the_program() {
    if skip_unmapped_root() {
        return;
    }
    let fixture = fixture();
    let project = open_project(&fixture);
    let before = show_setting(&fixture, &project, "retention.run_log_days");
    assert_eq!(before["value"], "14");
    assert_eq!(before["source"], "default");
    let text = run_limits(&fixture, &["settings", "show", "--project", &project]);
    assert!(text.status.success(), "{}", stderr(&text));
    assert!(String::from_utf8_lossy(&text.stdout).contains("retention.run_log_days"));
    assert!(String::from_utf8_lossy(&text.stdout).contains("only analyzes reviews"));
    let unknown = run_limits(
        &fixture,
        &[
            "settings",
            "show",
            "--project",
            "proj_ffffffffffffffffffffffffffffffff",
        ],
    );
    assert!(!unknown.status.success());
    assert!(stderr(&unknown).contains("project"), "{}", stderr(&unknown));
    let set = |key: &str, value: &str, actor: &str| {
        run_limits(
            &fixture,
            &[
                "settings",
                "set",
                key,
                value,
                "--project",
                &project,
                "--actor",
                actor,
            ],
        )
    };
    let done = set("retention.run_log_days", "30", "human:test");
    assert!(done.status.success(), "{}", stderr(&done));
    let after = show_setting(&fixture, &project, "retention.run_log_days");
    assert_eq!(after["value"], "30");
    assert_eq!(after["source"], "project");
    let agent = "agent:agent_0123456789abcdef0123456789abcde1";
    for (key, value, actor) in [
        ("memory.worker", "8g", agent),
        ("tokensave.pruning", "off", agent),
        ("retry.unknown", "1", "human:test"),
        ("retention.run_log_days", "0", "human:test"),
        ("data_dir", "/tmp", "human:test"),
    ] {
        let refused = set(key, value, actor);
        assert!(!refused.status.success(), "{key}={value} {actor}");
    }
    assert_eq!(
        show_setting(&fixture, &project, "retention.run_log_days")["value"],
        "30"
    );
    assert_eq!(
        show_setting(&fixture, &project, "memory.worker")["source"],
        "default"
    );
    assert_eq!(
        show_setting(&fixture, &project, "gateway_key")["value"],
        "not set"
    );
    assert_eq!(limits_events(&fixture.data).len(), 1);
    let changed = set("retention.run_log_days", "31", "human:test");
    assert!(changed.status.success(), "{}", stderr(&changed));
    let events = limits_events(&fixture.data);
    assert_eq!(events.len(), 2);
    let data: serde_json::Value =
        serde_json::from_str(&wefton_storage::st_audit_log::canonical_json(&events[1].1)).unwrap();
    let change = &data["changes"]["retention"];
    assert_eq!(change["before"]["run_log_days"], 30);
    assert_eq!(change["after"]["run_log_days"], 31);

    let list = run_limits(&fixture, &["models", "list", "--json"]);
    assert!(list.status.success(), "{}", stderr(&list));
    let list: serde_json::Value = serde_json::from_slice(&list.stdout).unwrap();
    assert_eq!(list["stale"], true);
    assert!(list["models"].is_array());
    assert!(
        list["note"]
            .as_str()
            .unwrap()
            .contains("wefton maintenance"),
        "{list}"
    );
    let filtered = run_limits(
        &fixture,
        &[
            "models",
            "list",
            "--runtime",
            "nonexistent.runtime",
            "--json",
        ],
    );
    assert!(filtered.status.success(), "{}", stderr(&filtered));
    let filtered: serde_json::Value = serde_json::from_slice(&filtered.stdout).unwrap();
    assert_eq!(filtered["models"].as_array().unwrap().len(), 0);
    use wefton_state_ports::store::StorePort;
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: fixture.data.clone(),
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 1024 * 1024,
        });
    let policy = wefton_storage::st_state_files::parse_json_text(r#"{"revision":1,"catalog":[{"model":"alpha","cli":"runtime.a","cliId":"alpha","efforts":["high"]},{"model":"beta","cli":"runtime.b","cliId":"beta","efforts":["low"]}],"assignments":{"leader":null}}"#).unwrap();
    let wefton_foundation::core_error::JsonValue::Object(fields) = policy else {
        panic!("policy")
    };
    if store.get("model-policy", "policy").unwrap().is_some() {
        store
            .update("model-policy", "policy", None, &mut |record| {
                record.fields = fields.clone();
                Ok(None)
            })
            .unwrap();
    } else {
        store
            .insert(
                "model-policy",
                &wefton_state_ports::store::InsertRecord {
                    id: "policy".into(),
                    fields,
                },
            )
            .unwrap();
    }
    let selected = run_limits(
        &fixture,
        &["models", "list", "--runtime", "runtime.a", "--json"],
    );
    assert!(selected.status.success(), "{}", stderr(&selected));
    let selected: serde_json::Value = serde_json::from_slice(&selected.stdout).unwrap();
    assert_eq!(selected["models"].as_array().unwrap().len(), 1);
    assert_eq!(selected["models"][0]["runtime"], "runtime.a");
    let human = run_limits(&fixture, &["models", "list", "--runtime", "runtime.a"]);
    assert!(human.status.success(), "{}", stderr(&human));
    let text = String::from_utf8(human.stdout).unwrap();
    assert!(text.contains("runtime.a  alpha"), "{text}");
    assert!(!text.contains("runtime.b  beta"), "{text}");
    assert!(!text.contains("beta"), "{text}");
}

#[test]
fn a_broken_pointer_file_stops_the_command_and_doctor_names_it() {
    let root = tempfile::tempdir().unwrap();
    let config = root.path().join("config");
    std::fs::create_dir_all(config.join("wefton")).unwrap();
    let pointer = config.join("wefton").join("config.json");
    let run_with_pointer = |args: &[&str]| {
        let mut command = crate::harness::ext::wefton_command();
        command
            .current_dir(root.path())
            .env_remove("WEFTON_DATA_DIR")
            .env("HOME", root.path())
            .env("XDG_CONFIG_HOME", &config)
            .env("XDG_DATA_HOME", root.path().join("share"))
            .args(args);
        run(command, "broken pointer")
    };
    for broken in ["not json", "{\"dataDir\":\"relative\"}"] {
        std::fs::write(&pointer, broken).unwrap();
        for args in [
            &["status"][..],
            &["project", "open"],
            &["host-service", "health"],
        ] {
            let output = run_with_pointer(args);
            assert!(!output.status.success(), "{broken} {args:?}");
            let text = stderr(&output);
            assert!(text.contains(&pointer.display().to_string()), "{text}");
            assert!(text.contains("wefton setup --data-dir"), "{text}");
        }
        let doctor = run_with_pointer(&["doctor", "--no-canary"]);
        assert!(!doctor.status.success());
        assert!(String::from_utf8_lossy(&doctor.stdout).contains("pointerFile"));
        assert!(run_with_pointer(&["version"]).status.success());
    }
    assert!(!root.path().join("share").exists(), "no data folder beside");
}

#[test]
fn real_iso_settings_show_names_environment_data_dir_source() {
    if skip_unmapped_root() {
        return;
    }
    let fixture = fixture();
    let mut command = crate::harness::ext::wefton_command();
    command
        .env("WEFTON_DATA_DIR", &fixture.data)
        .env_remove("WEFTON_AGENT_ID")
        .args(["settings", "show", "--json"]);
    let show = run(command, "settings show");
    assert!(show.status.success(), "{}", stderr(&show));
    let report: serde_json::Value = serde_json::from_slice(&show.stdout).unwrap();
    let data_dir = report["settings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["key"] == "data_dir")
        .unwrap();
    assert_eq!(data_dir["source"], "environment");
}

#[test]
fn real_iso_refuse_skill_counts_above_seat_limit() {
    if skip_unmapped_root() {
        return;
    }
    let fixture = fixture();
    let project = open_project(&fixture);
    for word in ["skills.link_top_k=9", r#"skills={"link_top_k":10}"#] {
        let result = run_limits(
            &fixture,
            &[
                "project",
                "limits",
                "set",
                "heartbeat_s=60",
                word,
                "--actor",
                "human:test",
                "--project",
                &project,
            ],
        );
        assert!(
            !result.status.success() && stderr(&result).contains("link_top_k"),
            "{result:?}"
        );
    }
    assert!(limits_events(&fixture.data).is_empty());
}

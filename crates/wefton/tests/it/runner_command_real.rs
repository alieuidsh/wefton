#![cfg(target_os = "linux")]

#[path = "support/sandbox_test_support.rs"]
mod sandbox_test_support;

#[path = "support/cmd_fixture.rs"]
mod cmd_fixture;
use cmd_fixture::*;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;
use std::process::Output;

impl Fixture {
    fn new() -> Option<Self> {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let repo = root.join("repo");
        let data = root.join("data 空");
        let evidence = root.join("evidence");
        let bin = root.join("bin");
        std::fs::create_dir(&repo).unwrap();
        std::fs::create_dir(&data).unwrap();
        std::fs::create_dir(&evidence).unwrap();
        std::fs::create_dir(&bin).unwrap();
        git(&repo, &["init", "-q"]);
        std::fs::write(repo.join("one"), "one").unwrap();
        git(&repo, &["add", "one"]);
        git(&repo, &["commit", "-qm", "one"]);
        for name in ["podman", "bwrap"] {
            let path = bin.join(name);
            wefton_testkit::exec_fixture::write_executable(&path, b"#!/bin/sh\nexit 0\n", 0o755)
                .unwrap();
        }

        let init = wefton_testkit::command_from(std::env::current_exe().unwrap())
            .current_dir(&repo)
            .env_clear()
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CEILING_DIRECTORIES", &root)
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .env("HOME", &root)
            .args([
                "--exact",
                "app_entry_tests::runner_command_real::sandbox_test_support::run",
                "--nocapture",
            ])
            .env("WEFTON_TEST_SANDBOX_DATA", &data)
            .env("WEFTON_TEST_SANDBOX_ACTOR", "human:test")
            .output()
            .unwrap();
        let uid = std::fs::metadata("/usr").unwrap().uid();
        if uid != 0 {
            let stderr = String::from_utf8_lossy(&init.stderr);
            assert_eq!(init.status.code(), Some(1), "{stderr}");
            assert!(
                stderr.contains(&format!("untrusted read-only root: /usr (uid={uid}, mode=")),
                "{stderr}"
            );
            assert!(stderr.contains("不信任的唯讀根目錄"), "{stderr}");
            if uid == 65534 {
                for text in [
                    "user-namespace container",
                    "nobody",
                    "run wefton on the host",
                    "container where /usr is owned by root",
                    "使用者命名空間容器",
                    "主機上執行 wefton",
                    "由 root 擁有",
                ] {
                    assert!(stderr.contains(text), "missing {text}: {stderr}");
                }
            }
            None
        } else {
            assert!(
                init.status.success(),
                "{}",
                String::from_utf8_lossy(&init.stderr)
            );
            let roots = data.join("sandbox/approved-roots.json");
            std::fs::write(&roots, serde_json::json!({"write": [root]}).to_string()).unwrap();
            std::fs::set_permissions(roots, std::fs::Permissions::from_mode(0o600)).unwrap();
            let output =
                wefton_testkit::wefton_command_from(crate::app_entry_tests::installed_wefton())
                    .args([
                        "project",
                        "open",
                        "--actor",
                        "human:test",
                        "--name",
                        "demo",
                        "--repo",
                    ])
                    .arg(&repo)
                    .arg("--worktree")
                    .arg(root.join("worker"))
                    .arg("--evidence-dir")
                    .arg(evidence)
                    .args(["--owner-agent", "worker-1", "--data-dir"])
                    .arg(&data)
                    .output()
                    .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let row: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
            Some(Self {
                _temp: temp,
                data,
                project: row["id"].as_str().unwrap().into(),
            })
        }
    }
    fn run(&self, args: &[&str]) -> Output {
        wefton_testkit::wefton_command_from(crate::app_entry_tests::installed_wefton())
            .args(args)
            .args(["--project", &self.project, "--data-dir"])
            .arg(&self.data)
            .output()
            .unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.run(&["runner", "stop"]);
    }
}

#[test]
fn runner_rejects_a_positional_project_before_acting_on_the_current_one() {
    let Some(f) = Fixture::new() else { return };
    for args in [
        &["runner", "stop", "other-project"][..],
        &["runner", "start", "other-project"],
        &["runner", "run", "other-project", "--once"],
        &["runner", "status", "other-project"],
    ] {
        let result = f.run(args);
        let error = String::from_utf8_lossy(&result.stderr);
        assert_eq!(result.status.code(), Some(2), "{args:?}: {error}");
        assert!(error.contains("--project"), "{args:?}: {error}");
    }
    let status = f.run(&["runner", "status", "--json"]);
    let json: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(json.get("daemon"), Some(&serde_json::Value::Null));
}

#[test]
fn runner_status_and_once_real() {
    if let Some(f) = Fixture::new() {
        let status = f.run(&["runner", "status", "--json"]);
        assert!(
            status.status.success(),
            "{}",
            String::from_utf8_lossy(&status.stderr)
        );
        let lines: Vec<_> = std::str::from_utf8(&status.stdout)
            .unwrap()
            .lines()
            .collect();
        assert_eq!(lines.len(), 1);
        let json: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
        assert!(json["daemon"].is_null());
        use wefton_state_ports::store::StorePort;
        let store =
            wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
                dir: f.data.join("projects").join(&f.project),
                lock_timeout: std::time::Duration::from_secs(60),
                max_cache_bytes: 0,
            });
        use wefton_foundation::core_error::JsonValue;
        let agent = "agent_04040404040404040404040404040401";
        store
            .insert(
                "agents",
                &wefton_state_ports::store::InsertRecord {
                    id: agent.into(),
                    fields: [
                        ("projectId".into(), JsonValue::String(f.project.clone())),
                        ("agentId".into(), JsonValue::String(agent.into())),
                        ("role".into(), JsonValue::String("worker".into())),
                        ("status".into(), JsonValue::String("IDLE".into())),
                    ]
                    .into(),
                },
            )
            .unwrap();
        let runs = f.data.join("runs");
        std::fs::create_dir_all(&runs).unwrap();
        let expired = runs.join("run_11111111111111111111111111111111.log");
        std::fs::File::create(&expired)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000))
            .unwrap();
        std::fs::write(
            expired.with_extension("json"),
            serde_json::json!({"projectId":f.project,"agentId":agent,"state":"done"}).to_string(),
        )
        .unwrap();
        let once = f.run(&["runner", "run", "--once"]);
        assert!(
            once.status.success(),
            "{}",
            String::from_utf8_lossy(&once.stderr)
        );
        assert!(
            !expired.exists(),
            "the scheduled prune must remove the old run log"
        );
        let after = f.run(&["runner", "status", "--json"]);
        assert!(after.status.success());
        let after: serde_json::Value = serde_json::from_slice(&after.stdout).unwrap();
        assert_eq!(after.get("daemon"), Some(&serde_json::Value::Null));
        let last = store
            .get("runner-maintenance", &f.project)
            .unwrap()
            .expect("scheduled maintenance must record success");
        let next = f.run(&["runner", "run", "--once"]);
        assert!(next.status.success());
        let again = store
            .get("runner-maintenance", &f.project)
            .unwrap()
            .unwrap();
        assert_eq!(again.version, last.version);
        let audit = std::fs::read_to_string(f.data.join("audit.log")).unwrap();
        let scheduled = audit
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter(|event| {
                event["actor"] == "system:runner" && event["action"] == "maintenance.pass"
            })
            .count();
        assert_eq!(scheduled, 1);
        let steps = crate::runner_command::scheduled_steps();
        let names: Vec<_> = steps.iter().map(|step| step.name()).collect();
        assert_eq!(
            names,
            [
                "prune",
                "wefton-release-check",
                "wefton-release-notice",
                "held-quota-read",
                "runtime-list",
                "runtime-updates",
                "runtime-models"
            ]
        );
        let denied =
            wefton_testkit::wefton_command_from(crate::app_entry_tests::installed_wefton())
                .args(["maintenance", "--actor", "system:runner", "--data-dir"])
                .arg(&f.data)
                .output()
                .unwrap();
        assert!(!denied.status.success());
        assert!(String::from_utf8_lossy(&denied.stderr).contains("scheduled_actor_reserved"));
        let missing = f.run(&["runner", "run"]);
        assert!(!missing.status.success());
        assert!(String::from_utf8_lossy(&missing.stderr).contains("once_required"));
    }
}

#[test]
fn runner_start_stop_real() {
    if let Some(f) = Fixture::new() {
        let data = f.data.clone();
        let project = f.project.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let output =
                wefton_testkit::wefton_command_from(crate::app_entry_tests::installed_wefton())
                    .args([
                        "runner",
                        "start",
                        "--interval",
                        "1",
                        "--project",
                        &project,
                        "--actor",
                        "human:test",
                        "--data-dir",
                    ])
                    .arg(data)
                    .output()
                    .unwrap();
            tx.send(output).ok();
        });
        let start = rx
            .recv_timeout(std::time::Duration::from_secs(60))
            .expect("runner start must release captured output");
        assert!(
            start.status.success(),
            "{}",
            String::from_utf8_lossy(&start.stderr)
        );
        let status = f.run(&["runner", "status", "--json"]);
        let value: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
        let pid = value["daemon"]["pid"].as_u64().unwrap();
        assert_eq!(
            value["daemon"]["alive"],
            true,
            "status={value}, start stderr={}, stderr={}",
            String::from_utf8_lossy(&start.stderr),
            String::from_utf8_lossy(&status.stderr)
        );
        // Uninstall sees the runner at work in this folder and says how to stop it.
        let scratch = tempfile::tempdir().unwrap();
        let uninstall = |args: &[&str]| {
            wefton_testkit::wefton_command_from(crate::app_entry_tests::installed_wefton())
                .args(args)
                .arg("--data-dir")
                .arg(&f.data)
                .env("HOME", scratch.path())
                .output()
                .unwrap()
        };
        let plan = uninstall(&["uninstall", "--json"]);
        let plan: serde_json::Value = serde_json::from_slice(&plan.stdout).unwrap();
        let refused = uninstall(&[
            "uninstall",
            "--yes",
            "--plan",
            plan["planId"].as_str().unwrap(),
        ]);
        let why = String::from_utf8_lossy(&refused.stderr).into_owned();
        assert!(!refused.status.success(), "{why}");
        assert!(
            why.contains("uninstall_in_use") && why.contains(&format!("{pid}: ")),
            "{why}"
        );
        assert!(
            why.contains(&format!("wefton runner stop --project {}", f.project)),
            "{why}"
        );
        let duplicate = f.run(&["runner", "start"]);
        let stop = f.run(&["runner", "stop"]);
        assert!(
            stop.status.success(),
            "{}",
            String::from_utf8_lossy(&stop.stderr)
        );
        assert!(!duplicate.status.success());
        assert!(String::from_utf8_lossy(&duplicate.stderr).contains("runner_already_running"));
        assert!(!Path::new(&format!("/proc/{pid}")).exists());
    }
}

#[test]
fn runner_spawn_request_routes_to_daemon() {
    use wefton_execution_ports::runner_host::{RunnerHostPort, RunnerLaunchSnapshot};
    if let Some(f) = Fixture::new() {
        let profile = RunnerLaunchSnapshot {
            executable: std::fs::canonicalize(crate::app_entry_tests::installed_wefton()).unwrap(),
            cwd: std::env::current_dir().unwrap(),
            environment: Default::default(),
            data_root: f.data.clone(),
            project_id: f.project.clone(),
            actor: "human:test".into(),
            interval: std::time::Duration::from_secs(1),
            paused: false,
        };
        let host = wefton_process::native_runner_host(Some(&profile)).unwrap();
        let spawn = host.daemon_spawn_request(&f.project).unwrap();
        let mut cmd = wefton_testkit::command_from(&spawn.command);
        cmd.args(&spawn.argv)
            .current_dir(&spawn.cwd)
            .env_clear()
            .envs(&spawn.environment)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        // Project open leaves the project database uninitialized. Start with
        // a confirmed empty status so the daemon and poller don't create it concurrently.
        let before = f.run(&["runner", "status", "--json"]);
        assert!(before.status.success(), "{before:?}");
        let initial: serde_json::Value = serde_json::from_slice(&before.stdout).unwrap();
        assert!(initial["daemon"].is_null());
        let mut child = wefton_process::test_guard::ChildGuard::spawn(&mut cmd).unwrap();
        // What is judged is that the daemon gets there, not how fast: the
        // limits here only end a hang. A full computer took over 5 s.
        let until = std::time::Instant::now() + std::time::Duration::from_secs(120);
        let mut seen = false;
        while std::time::Instant::now() < until {
            let status = f.run(&["runner", "status", "--json"]);
            assert!(
                status.status.success(),
                "runner status failed: {}",
                String::from_utf8_lossy(&status.stderr)
            );
            let row: serde_json::Value =
                serde_json::from_slice(&status.stdout).unwrap_or_else(|error| {
                    panic!(
                        "invalid runner status JSON: {error}; stderr: {}",
                        String::from_utf8_lossy(&status.stderr)
                    )
                });
            if row["daemon"]["pid"].as_u64() == Some(u64::from(child.id()))
                && row["daemon"]["alive"] == true
            {
                seen = true;
                break;
            }
            if child.try_wait().unwrap().is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let project = f.project.clone();
        let data = f.data.clone();
        let stop = std::thread::spawn(move || {
            wefton_testkit::wefton_command_from(crate::app_entry_tests::installed_wefton())
                .args([
                    "runner",
                    "stop",
                    "--project",
                    &project,
                    "--actor",
                    "human:test",
                    "--data-dir",
                ])
                .arg(data)
                .output()
                .unwrap()
        });
        let until = std::time::Instant::now() + std::time::Duration::from_secs(120);
        while child.try_wait().unwrap().is_none() && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        if child.try_wait().unwrap().is_none() {
            let _ = child.kill();
        }
        let _ = child.wait();
        let stopped = stop.join().unwrap();
        assert!(seen, "spawned argv did not reach daemon loop");
        assert!(
            stopped.status.success(),
            "{}",
            String::from_utf8_lossy(&stopped.stderr)
        );
    }
}

#[test]
fn runtime_holds_status_expiry_and_human_clear() {
    use wefton_state_ports::store::StatePorts;
    use wefton_usage::runtime_holds::{self, HoldKind, RuntimeHold};
    let Some(f) = Fixture::new() else {
        return;
    };
    let store = wefton_storage::st_store::storage_state_ports(
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: f.data.clone(),
            lock_timeout: std::time::Duration::from_secs(60),
            max_cache_bytes: 0,
        }),
        wefton_storage::st_audit_log::open_audit_log(
            wefton_storage::st_audit_log::AuditLogOptions {
                file: f.data.join("audit.log"),
                lock_timeout: std::time::Duration::from_secs(60),
                max_segment_bytes: 4096,
            },
        ),
        Box::new(wefton_host_state::fs_boundary::host_filesystem_adapter(&f.data).unwrap()),
        Box::new(wefton_host_state::signin_store::host_credential_store(&f.data, vec![]).unwrap()),
    );
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let mut relay = || Ok(());
    for (pool, kind) in [
        ("codex", HoldKind::Quota { reset_at: None }),
        (
            "other",
            HoldKind::Rate {
                attempt: 1,
                next_eligible: now + 60_000,
                retry_after: None,
            },
        ),
        (
            "expired",
            HoldKind::Rate {
                attempt: 1,
                next_eligible: now + 1,
                retry_after: None,
            },
        ),
    ] {
        runtime_holds::set(
            store.store(),
            RuntimeHold {
                key: wefton_usage::runtime_holds::HoldKey::new(pool, "default").unwrap(),
                set_at: now,
                reason: "fixture".into(),
                kind,
                notice_sent: false,
            },
            "system",
            &mut relay,
        )
        .unwrap();
    }
    let once = f.run(&["runner", "run", "--once"]);
    assert!(
        once.status.success(),
        "{}",
        String::from_utf8_lossy(&once.stderr)
    );
    assert!(
        runtime_holds::load(
            store.store(),
            &wefton_usage::runtime_holds::HoldKey::new("expired", "default").unwrap(),
            now + 60_000,
            &mut relay
        )
        .unwrap()
        .is_none()
    );
    let audit_after_round = std::fs::read_to_string(f.data.join("audit.log")).unwrap();
    assert!(audit_after_round.contains("runtime_hold.expire"));
    let status = f.run(&["runner", "status", "--json"]);
    assert!(
        status.status.success(),
        "{}",
        String::from_utf8_lossy(&status.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert!(
        json["quota_holds"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["pool"] == "codex"
                && v["next_eligible_ms"].is_null()
                && v["last_class"] == "quota")
    );
    assert!(
        json["rate_holds"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["pool"] == "other" && v["last_class"] == "rate")
    );
    let run_clear = |actor| {
        wefton_testkit::wefton_command_from(crate::app_entry_tests::installed_wefton())
            .args([
                "runtime-hold",
                "clear",
                "--pool",
                "codex",
                "--actor",
                actor,
                "--data-dir",
            ])
            .arg(&f.data)
            .output()
            .unwrap()
    };
    assert!(!run_clear("agent:test").status.success());
    assert!(run_clear("human:test").status.success());
    assert!(
        runtime_holds::load(
            store.store(),
            &wefton_usage::runtime_holds::HoldKey::new("codex", "default").unwrap(),
            now + 60_000,
            &mut relay
        )
        .unwrap()
        .is_none()
    );
    let audit = std::fs::read_to_string(f.data.join("audit.log")).unwrap();
    assert!(audit.contains("runtime_hold.clear"));
}

#[test]
fn runtime_hold_clear_reports_the_cleared_codex_side_group() {
    check_clear_side_group("openai.codex");
}

#[test]
fn runtime_hold_clear_preserves_the_named_account_with_explicit_group() {
    check_clear_side_group("openai.codex#first");
}

fn check_clear_side_group(pool: &str) {
    use wefton_state_ports::store::StatePorts;
    use wefton_usage::runtime_holds::{self, HoldKey, HoldKind, RuntimeHold};
    let Some(f) = Fixture::new() else {
        return;
    };
    let store = wefton_storage::st_store::storage_state_ports(
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: f.data.clone(),
            lock_timeout: std::time::Duration::from_secs(60),
            max_cache_bytes: 0,
        }),
        wefton_storage::st_audit_log::open_audit_log(
            wefton_storage::st_audit_log::AuditLogOptions {
                file: f.data.join("audit.log"),
                lock_timeout: std::time::Duration::from_secs(60),
                max_segment_bytes: 4096,
            },
        ),
        Box::new(wefton_host_state::fs_boundary::host_filesystem_adapter(&f.data).unwrap()),
        Box::new(wefton_host_state::signin_store::host_credential_store(&f.data, vec![]).unwrap()),
    );
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let mut relay = || Ok(());
    let key = HoldKey::new(pool, "gpt-5.6-terra").unwrap();
    let account = HoldKey::new(pool, "default").unwrap();
    runtime_holds::set(
        store.store(),
        RuntimeHold {
            key: account.clone(),
            set_at: now,
            reason: "quota".into(),
            kind: HoldKind::Quota {
                reset_at: Some(now + 300_000),
            },
            notice_sent: false,
        },
        "system",
        &mut relay,
    )
    .unwrap();
    runtime_holds::set(
        store.store(),
        RuntimeHold {
            key: key.clone(),
            set_at: now,
            reason: "quota".into(),
            kind: HoldKind::Quota {
                reset_at: Some(now + 600_000),
            },
            notice_sent: false,
        },
        "system",
        &mut relay,
    )
    .unwrap();
    let out = wefton_testkit::wefton_command_from(crate::app_entry_tests::installed_wefton())
        .args([
            "runtime-hold",
            "clear",
            "--pool",
            pool,
            "--group",
            "gpt-5.6-terra",
            "--actor",
            "human:test",
            "--data-dir",
        ])
        .arg(&f.data)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["cleared"], true, "{json}");
    assert_eq!(json["pool"], pool, "{json}");
    assert_eq!(json["quota_group"], "gpt-5.6-terra", "{json}");
    assert!(
        runtime_holds::peek(store.store(), &account, now + 1)
            .unwrap()
            .is_some()
    );
    assert!(
        runtime_holds::load(store.store(), &key, now + 1, &mut relay)
            .unwrap()
            .is_none()
    );
}

#[test]
fn runner_status_reports_waiting_shape_real() {
    if let Some(f) = Fixture::new() {
        let once = f.run(&["runner", "run", "--once"]);
        assert!(
            once.status.success(),
            "{}",
            String::from_utf8_lossy(&once.stderr)
        );
        let status = f.run(&["runner", "status", "--json"]);
        assert!(
            status.status.success(),
            "{}",
            String::from_utf8_lossy(&status.stderr)
        );
        let value: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
        let waiting = value
            .get("waiting")
            .and_then(|w| w.as_array())
            .expect("waiting[] present");
        assert!(
            waiting.is_empty(),
            "idle runner waits for nothing: {waiting:?}"
        );
    }
}

#[path = "support/auto_wake_real.rs"]
mod auto_wake_real;

#[path = "support/auto_stall_real.rs"]
mod auto_stall_real;

#[test]
fn zzz_p0_zero_children() {
    wefton_process::test_guard::assert_no_leftover_children();
}

#[test]
fn runner_status_json_failure_has_an_outcome() {
    let output = wefton_testkit::wefton_command_from(crate::app_entry_tests::installed_wefton())
        .args([
            "runner",
            "status",
            "--json",
            "--project",
            "bad",
            "--interval",
            "invalid",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let row: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("status failure JSON");
    assert_eq!(row["error"], "runner_status_failed");
    assert!(!output.stderr.is_empty());
}

/// Spawn the daemon under test: the short interval keeps the test fast,
/// and `None` takes the production default of 10s.
fn spawn_runner_daemon(
    f: &Fixture,
    interval: Option<&str>,
) -> wefton_process::test_guard::ChildGuard {
    let mut cmd = wefton_testkit::wefton_command_from(crate::app_entry_tests::installed_wefton());
    cmd.args(["runner", "start", "--no-restart", "--daemon"]);
    if let Some(seconds) = interval {
        cmd.args(["--interval", seconds]);
    }
    cmd.args([
        "--project",
        &f.project,
        "--actor",
        "human:test",
        "--data-dir",
    ])
    .arg(&f.data)
    .stdout(std::process::Stdio::null())
    .stderr(std::process::Stdio::piped());
    wefton_process::test_guard::ChildGuard::spawn(&mut cmd).unwrap()
}

/// Wait until the daemon served `rounds` alive rounds with the folder in place.
fn wait_alive_rounds(f: &Fixture, rounds: u32) {
    let mut alive_rounds = 0;
    let start = std::time::Instant::now();
    while alive_rounds < rounds && start.elapsed() < std::time::Duration::from_secs(60) {
        let status = f.run(&["runner", "status", "--json"]);
        if status.status.success() {
            let row: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
            if row["daemon"]["alive"] == true {
                alive_rounds += 1;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(1100));
    }
    assert_eq!(
        alive_rounds, rounds,
        "the daemon never served {rounds} rounds"
    );
}

/// Wait up to `secs` for the daemon to exit itself; kill it when it does not.
fn wait_daemon_exit(daemon: &mut wefton_process::test_guard::ChildGuard, secs: u64) -> bool {
    let start = std::time::Instant::now();
    while daemon.try_wait().unwrap().is_none()
        && start.elapsed() < std::time::Duration::from_secs(secs)
    {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let exited = daemon.try_wait().unwrap().is_some();
    if !exited {
        let _ = daemon.kill();
    }
    exited
}

/// a runner whose data folder is removed ends itself at its
/// next round instead of recreating the folder: no new turn, one line on
/// stderr in both languages, and the folder stays gone.
#[test]
fn real_iso_runner_ends_when_data_dir_removed() {
    ends_when_data_dir_removed(Some("1"));
}

#[test]
fn real_iso_runner_ends_when_data_dir_removed_at_the_default_interval() {
    ends_when_data_dir_removed(None);
}

fn ends_when_data_dir_removed(interval: Option<&str>) {
    let Some(f) = Fixture::new() else {
        return;
    };
    let mut daemon = spawn_runner_daemon(&f, interval);
    wait_alive_rounds(&f, 2);
    // The folder goes away; the next round must end the daemon, not rebuild it.
    // The daemon may write a file while the removal walks: remove again.
    let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while let Err(error) = std::fs::remove_dir_all(&f.data) {
        match error.kind() {
            std::io::ErrorKind::NotFound => break,
            std::io::ErrorKind::DirectoryNotEmpty if std::time::Instant::now() < end => {}
            _ => panic!("cannot remove the data folder: {error}"),
        }
    }
    let exited = wait_daemon_exit(&mut daemon, 60);
    let out = daemon.wait_with_output().unwrap();
    assert!(
        exited && out.status.success(),
        "the daemon must end itself once its data folder is gone: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        !f.data.exists(),
        "the data folder must stay gone, not come back"
    );
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(
        said.contains("data folder is gone") && said.contains("資料夾已消失"),
        "one line on stderr in both languages: {said}"
    );
}

/// another folder in place of the data folder is also gone:
/// the runner ends and writes nothing into the replacement.
#[test]
fn real_iso_runner_ends_when_data_dir_replaced() {
    ends_when_data_dir_replaced(Some("1"));
}

#[test]
fn real_iso_runner_ends_when_data_dir_replaced_at_the_default_interval() {
    ends_when_data_dir_replaced(None);
}

fn ends_when_data_dir_replaced(interval: Option<&str>) {
    let Some(f) = Fixture::new() else {
        return;
    };
    let mut daemon = spawn_runner_daemon(&f, interval);
    wait_alive_rounds(&f, 2);
    // Exchange the directories while the daemon is alive. Recursive removal
    // races with its current round and leaves a gap in which it can see absence.
    let parent = f.data.parent().unwrap();
    let replacement = parent.join("replacement");
    std::fs::create_dir(&replacement).unwrap();
    let parent = std::fs::File::open(parent).unwrap();
    rustix::fs::renameat_with(
        &parent,
        f.data.file_name().unwrap(),
        &parent,
        "replacement",
        rustix::fs::RenameFlags::EXCHANGE,
    )
    .unwrap();
    let exited = wait_daemon_exit(&mut daemon, 60);
    let out = daemon.wait_with_output().unwrap();
    assert!(
        exited && out.status.success(),
        "the daemon must end itself once its data folder is replaced: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(
        said.contains("data folder is gone") && said.contains("資料夾已消失"),
        "one line on stderr in both languages: {said}"
    );
    assert!(
        std::fs::read_dir(&f.data).unwrap().next().is_none(),
        "nothing is written into the replacement folder"
    );
}

/// a folder that cannot be reached for a moment (here: no
/// permission) is not gone: the runner waits, says so, and only ends after
/// the unreadable limit.
#[test]
fn real_iso_runner_waits_when_data_dir_unreachable() {
    use std::os::unix::fs::PermissionsExt;
    let Some(f) = Fixture::new() else {
        return;
    };
    let mut daemon = spawn_runner_daemon(&f, Some("1"));
    wait_alive_rounds(&f, 2);
    std::fs::set_permissions(&f.data, std::fs::Permissions::from_mode(0o000)).unwrap();
    // A superuser reaches anything: then there is nothing to assert.
    if std::fs::File::open(&f.data).is_ok() {
        std::fs::set_permissions(&f.data, std::fs::Permissions::from_mode(0o700)).unwrap();
        let _ = daemon.kill();
        let _ = daemon.wait_with_output();
        eprintln!("SKIP: privileged user bypasses file permissions");
        return;
    }
    let lost = std::time::Instant::now();
    while daemon.try_wait().unwrap().is_none()
        && lost.elapsed() < std::time::Duration::from_secs(60)
    {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let waited = lost.elapsed();
    std::fs::set_permissions(&f.data, std::fs::Permissions::from_mode(0o700)).unwrap();
    let exited = daemon.try_wait().unwrap().is_some();
    if !exited {
        let _ = daemon.kill();
    }
    let out = daemon.wait_with_output().unwrap();
    assert!(
        exited,
        "the daemon must end after the unreadable limit: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        waited >= std::time::Duration::from_secs(1),
        "the daemon must wait, not end at once: {waited:?}: {}: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(
        said.contains("waiting") && said.contains("等待中"),
        "the wait is said in both languages: {said}"
    );
    // Either side of the one shared unreadable limit may trip first: the
    // stop reads or the folder check. Both name the limit in both
    // languages and both exit in error.
    let store_limit = said.contains("cannot be read") && said.contains("無法讀取專案儲存");
    let folder_limit = said.contains("cannot be reached") && said.contains("無法存取資料夾");
    assert!(
        store_limit || folder_limit,
        "the limit is said in both languages, status {}: {said}",
        out.status
    );
    assert!(
        !out.status.success(),
        "the limit ends the daemon in error: {said}"
    );
    assert!(f.data.is_dir(), "a waiting runner removes nothing");
}

/// at the default interval an unreachable folder counts once per round,
/// not once per 250ms poll: past one full 10s sleep the daemon is still
/// waiting (per-poll counting would have ended it in ~2.5s), and it stops
/// cleanly once the folder is back and asked.
#[test]
fn real_iso_runner_waits_while_data_dir_unreachable_at_the_default_interval() {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::Ordering;
    let Some(f) = Fixture::new() else {
        return;
    };
    let mut daemon = spawn_runner_daemon(&f, None);
    wait_alive_rounds(&f, 2);
    std::fs::set_permissions(&f.data, std::fs::Permissions::from_mode(0o000)).unwrap();
    // A superuser reaches anything: then there is nothing to assert.
    if std::fs::File::open(&f.data).is_ok() {
        std::fs::set_permissions(&f.data, std::fs::Permissions::from_mode(0o700)).unwrap();
        let _ = daemon.kill();
        let _ = daemon.wait_with_output();
        eprintln!("SKIP: privileged user bypasses file permissions");
        return;
    }
    std::thread::sleep(std::time::Duration::from_secs(13));
    assert!(
        daemon.try_wait().unwrap().is_none(),
        "the daemon must still wait past one default interval, not trip the limit"
    );
    std::fs::set_permissions(&f.data, std::fs::Permissions::from_mode(0o700)).unwrap();
    // Reap the daemon promptly when it exits: until reaped it stays a
    // zombie, which still answers kill(0), so `runner stop` would otherwise
    // wait out its whole grace and report a failure.
    let reaped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop = std::thread::scope(|scope| {
        scope.spawn(|| {
            while daemon.try_wait().unwrap().is_none() && !reaped.load(Ordering::SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        });
        let stop = f.run(&["runner", "stop"]);
        reaped.store(true, Ordering::SeqCst);
        stop
    });
    assert!(
        stop.status.success(),
        "the daemon must stop once asked: {}",
        String::from_utf8_lossy(&stop.stderr)
    );
    let exited = wait_daemon_exit(&mut daemon, 30);
    let out = daemon.wait_with_output().unwrap();
    assert!(exited, "the daemon must stop once asked");
    assert!(
        out.status.success(),
        "a waited-out blindness ends cleanly: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(
        said.contains("waiting") && said.contains("等待中"),
        "the wait is said in both languages: {said}"
    );
    assert!(f.data.is_dir(), "a waiting runner removes nothing");
}

/// A running runner refuses uninstall until the user stops it.
#[test]
fn real_iso_uninstall_refuses_until_runner_stops() {
    let Some(f) = Fixture::new() else {
        return;
    };
    // Marked as wefton's, as setup would have marked it.
    std::fs::write(
        f.data.join(".wefton-made"),
        format!("wefton-data 1\n{}\n", f.data.display()),
    )
    .unwrap();
    let scratch = tempfile::tempdir().unwrap();
    std::fs::set_permissions(scratch.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let run = |command: &mut std::process::Command| {
        command.env("HOME", scratch.path());
        use std::io::{Read, Seek};
        let mut stdout = tempfile::tempfile().unwrap();
        let mut stderr = tempfile::tempfile().unwrap();
        command
            .stdout(stdout.try_clone().unwrap())
            .stderr(stderr.try_clone().unwrap());
        let mut child = command.spawn().unwrap();
        assert!(child.id() > 1);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if std::time::Instant::now() >= deadline {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("uninstall command did not complete");
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        let mut out = Vec::new();
        let mut err = Vec::new();
        stdout.rewind().unwrap();
        stderr.rewind().unwrap();
        const OUTPUT_LIMIT: u64 = 1024 * 1024;
        stdout.take(OUTPUT_LIMIT + 1).read_to_end(&mut out).unwrap();
        stderr.take(OUTPUT_LIMIT + 1).read_to_end(&mut err).unwrap();
        assert!(
            out.len() <= OUTPUT_LIMIT as usize,
            "uninstall stdout too large"
        );
        assert!(
            err.len() <= OUTPUT_LIMIT as usize,
            "uninstall stderr too large"
        );
        std::process::Output {
            status,
            stdout: out,
            stderr: err,
        }
    };
    let installed = run(wefton_testkit::command_from("/bin/sh")
        .current_dir(scratch.path())
        .args([
            "-ec",
            r#"
            mkdir -p test/bin
            strip -o test/bin/wefton "$1"
            tar -I 'gzip -1' -cf test.tar.gz test
            sha256sum test.tar.gz > sums
            sh "$2" --archive test.tar.gz --sums sums
        "#,
            "sh",
        ])
        .arg(crate::app_entry_tests::installed_wefton())
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../install.sh")));
    assert!(installed.status.success(), "{installed:?}");
    let program = scratch.path().join(".local/bin/wefton");
    let data = f.data.clone();
    let project = f.project.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let output =
            wefton_testkit::wefton_command_from(crate::app_entry_tests::installed_wefton())
                .args([
                    "runner",
                    "start",
                    "--interval",
                    "1",
                    "--project",
                    &project,
                    "--actor",
                    "human:test",
                    "--data-dir",
                ])
                .arg(data)
                .output()
                .unwrap();
        tx.send(output).ok();
    });
    let start = rx
        .recv_timeout(std::time::Duration::from_secs(60))
        .expect("runner start must release captured output");
    assert!(
        start.status.success(),
        "{}",
        String::from_utf8_lossy(&start.stderr)
    );
    let mut pid = 0;
    let start_wait = std::time::Instant::now();
    while start_wait.elapsed() < std::time::Duration::from_secs(60) {
        let status = f.run(&["runner", "status", "--json"]);
        if status.status.success() {
            let row: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
            if row["daemon"]["alive"] == true {
                pid = row["daemon"]["pid"].as_u64().unwrap();
                break;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    assert!(pid > 1, "the runner never came up");
    let uninstall = |args: &[&str]| {
        run(wefton_testkit::wefton_command_from(&program)
            .args(args)
            .arg("--data-dir")
            .arg(&f.data))
    };
    let plan = uninstall(&["uninstall", "--json"]);
    assert!(plan.status.success(), "{plan:?}");
    let plan: serde_json::Value = serde_json::from_slice(&plan.stdout).unwrap();
    let refused = uninstall(&[
        "uninstall",
        "--yes",
        "--plan",
        plan["planId"].as_str().unwrap(),
    ]);
    let why = String::from_utf8_lossy(&refused.stderr);
    assert!(!refused.status.success(), "{why}");
    assert!(
        why.contains("uninstall_in_use") && why.contains(&format!("{pid}: ")),
        "{why}"
    );
    assert!(
        why.contains(&format!("wefton runner stop --project {}", f.project)),
        "{why}"
    );
    assert!(program.is_file());
    assert!(f.data.join("wefton.db").is_file(), "nothing removed yet");
    let stop = f.run(&["runner", "stop"]);
    assert!(
        stop.status.success(),
        "{}",
        String::from_utf8_lossy(&stop.stderr)
    );
    assert!(!Path::new(&format!("/proc/{pid}")).exists());
    let again = uninstall(&["uninstall", "--json"]);
    assert!(
        again.status.success(),
        "{}",
        String::from_utf8_lossy(&again.stderr)
    );
    let again: serde_json::Value = serde_json::from_slice(&again.stdout).unwrap();
    let done = uninstall(&[
        "uninstall",
        "--yes",
        "--plan",
        again["planId"].as_str().unwrap(),
    ]);
    assert!(
        done.status.success(),
        "a leftover process of the folder would refuse: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    assert!(!program.exists());
    assert!(
        scratch
            .path()
            .join(".local/share/wefton/installed")
            .is_file()
    );
    assert!(f.data.join("wefton.db").is_file());
}

/// A daemon started the way a person starts it keeps every one
/// of the person's folder variables, so it resolves the same sign-ins,
/// state, config, data and cache folders as the person's own commands.
/// Read from the live daemon, not from a helper: what is judged is the
/// environment the start path really hands over. Walks the one daemon
/// list, so a variable added there is pinned here.
fn user_bus_present() -> bool {
    let dir = std::env::var_os("WEFTON_TEST_XDG_RUNTIME_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::PathBuf::from(format!("/run/user/{}", rustix::process::geteuid().as_raw()))
        });
    dir.join("bus").exists()
}

#[test]
fn real_daemon_inherits_the_persons_xdg_folders() {
    // Without a live user bus on this host there is no supervision to start
    // through; the folders stay pinned where a bus runs.
    if !user_bus_present() {
        eprintln!("SKIP real_daemon_inherits_the_persons_xdg_folders: no user bus on this host");
        return;
    }
    if let Some(f) = Fixture::new() {
        let root = f.data.parent().unwrap().to_path_buf();
        let folders: Vec<(String, std::path::PathBuf)> =
            wefton_contracts::child_env::PERSON_FOLDER_VAR_NAMES
                .iter()
                .enumerate()
                .map(|(at, name)| (name.to_string(), root.join(format!("daemon-var-{at}"))))
                .collect();
        for (_, dir) in &folders {
            std::fs::create_dir_all(dir).unwrap();
        }
        let mut start =
            wefton_testkit::wefton_command_from(crate::app_entry_tests::installed_wefton());
        start
            .args([
                "runner",
                "start",
                "--interval",
                "1",
                "--project",
                &f.project,
                "--actor",
                "human:test",
                "--data-dir",
            ])
            .arg(&f.data);
        for (name, dir) in &folders {
            start.env(name, dir);
        }
        // Socket addresses are offered too: folder names pass, sockets do not.
        start.env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/tmp/bus-sentinel");
        start.env("SSH_AUTH_SOCK", "/tmp/ssh-sentinel");
        let started = start.output().unwrap();
        assert!(
            started.status.success(),
            "{}",
            String::from_utf8_lossy(&started.stderr)
        );
        let status = f.run(&["runner", "status", "--json"]);
        assert!(
            status.status.success(),
            "{}",
            String::from_utf8_lossy(&status.stderr)
        );
        let value: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
        let pid = value["daemon"]["pid"].as_u64().unwrap();
        assert_eq!(value["daemon"]["alive"], true, "status={value}");
        let environ = std::fs::read(format!("/proc/{pid}/environ")).unwrap();
        let entries: Vec<&[u8]> = environ.split(|byte| *byte == 0).collect();
        for (name, dir) in &folders {
            let want = format!("{name}={}", dir.display());
            assert!(
                entries.contains(&want.as_bytes()),
                "the live daemon (pid {pid}) misses {want}"
            );
        }
        // Under systemd supervision the unit also inherits the manager's own
        // environment; what must not pass is the STARTER's sockets. The
        // sentinel values prove it: any starter-passed socket would show.
        for sentinel in ["bus-sentinel", "ssh-sentinel"] {
            assert!(
                !entries.iter().any(|entry| {
                    entry
                        .windows(sentinel.len())
                        .any(|window| window == sentinel.as_bytes())
                }),
                "the live daemon (pid {pid}) must not inherit the starter value {sentinel}"
            );
        }
        // The fixture stops the runner when it drops.
    }
}

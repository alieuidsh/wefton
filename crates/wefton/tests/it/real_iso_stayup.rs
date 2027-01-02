//! Real systemd user-manager tests for STAYUP:
//! - daemon crash under user unit restarts and notices the leader once
//! - a child process survives daemon crash (`KillMode=process`)
//! - five crashes in a row stop with a `restart_limit` leader notice
//! - `wefton runner resume` starts only projects whose wanted state is `run`
//! - `runner.start_at_login` installs/removes the login resume unit
//! - `wefton uninstall` removes only an owned login resume unit
//!
//! Every test uses its own unique data folder, unique unit names, and cleans
//! up in `Drop`. No other unit is ever touched.

#![cfg(target_os = "linux")]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[cfg(feature = "test-runtime")]
use tempfile::TempDir;
use wefton_execution_ports::process::{ProcessSpawnRequest, SpawnControls};
use wefton_process::runner_unit;

fn wefton_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_wefton"))
}

fn has_user_manager() -> bool {
    runner_unit::is_available()
}

/// The gate runs without a login environment; the product finds the user
/// manager by the account's own folder, and so do these tests.
fn user_manager_command(program: &str) -> std::process::Command {
    let mut command = wefton_testkit::command_from(program);
    if std::env::var_os("XDG_RUNTIME_DIR").is_none() {
        let uid = rustix::process::getuid().as_raw();
        command.env("XDG_RUNTIME_DIR", format!("/run/user/{uid}"));
    }
    command
}

fn systemctl_show(service: &str, props: &[&str]) -> Option<String> {
    if !runner_unit::is_own_runner_unit(service.strip_suffix(".service").unwrap_or("")) {
        return None;
    }
    let mut cmd = user_manager_command(runner_unit::SYSTEMCTL);
    cmd.arg("--user").arg("show");
    for prop in props {
        cmd.arg(format!("--property={prop}"));
    }
    cmd.arg(service);
    let out = cmd.output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn prop_value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines()
        .find_map(|line| line.strip_prefix(&format!("{key}=")))
}

struct UnitGuard {
    units: Vec<String>,
    data_dirs: Vec<PathBuf>,
    home: Option<PathBuf>,
}

/// Our own units only: runner units by prefix, plus our own stand-in turn
/// scopes (unique per test run, marked `-stayup-`). Nothing else is named.
fn is_own_test_unit(full: &str) -> bool {
    let bare = full.strip_suffix(".service").unwrap_or(full);
    if runner_unit::is_own_runner_unit(bare) {
        return true;
    }
    full.starts_with("wefton-bwrap-")
        && full.contains("-stayup-")
        && full.ends_with(".scope")
        && full
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// Run one `systemctl --user` call with a bound: spawn, wait up to
/// `timeout`, kill past it. An unbounded `.output()` in a `Drop` can hang
/// the gate behind a stuck manager.
fn systemctl_bounded(args: &[&str], timeout: Duration) -> Option<std::process::Output> {
    let mut child = user_manager_command(runner_unit::SYSTEMCTL)
        .arg("--user")
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .ok()?;
    let _noted = wefton_testkit::testproc::NotedSpawn::note(&child);
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return child.wait_with_output().ok(),
            Ok(None) if start.elapsed() < timeout => {
                std::thread::sleep(Duration::from_millis(50));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

/// What `systemctl show` said about the unit's cgroup: a verified path, a
/// verified absence, or (every error, timeout or missing answer) unknown.
/// Unknown is never empty: the wait below waits on, and fails red at the end.
#[derive(Debug, PartialEq, Eq)]
enum UnitCgroup {
    Present(PathBuf),
    Absent,
    Unknown,
}

/// The unit's cgroup below `/sys/fs/cgroup`, from `systemctl show`. Only a
/// successful answer with an explicitly empty control group is a verified
/// absence (no cgroup, nothing to drain); anything the manager did not say
/// is [`UnitCgroup::Unknown`], never empty.
fn unit_cgroup(unit: &str) -> UnitCgroup {
    let Some(out) = systemctl_bounded(
        &["show", unit, "--property=ControlGroup,LoadState"],
        Duration::from_secs(10),
    ) else {
        return UnitCgroup::Unknown;
    };
    unit_cgroup_from_show(out.status.success(), &String::from_utf8_lossy(&out.stdout))
}

/// [`unit_cgroup`] over one canned `show` answer, for tests of the mapping
/// itself: only what the manager verified counts; every error or missing
/// property is unknown. An explicitly empty control group is a verified
/// answer, not a missing one: a failed unit with no processes left shows
/// `ControlGroup=` empty, and with no cgroup there is nothing to drain.
fn unit_cgroup_from_show(status_ok: bool, stdout: &str) -> UnitCgroup {
    if !status_ok {
        return UnitCgroup::Unknown;
    }
    match prop_value(stdout, "ControlGroup") {
        Some(group) if !group.is_empty() => {
            UnitCgroup::Present(PathBuf::from("/sys/fs/cgroup").join(group.trim_start_matches('/')))
        }
        Some(_) => UnitCgroup::Absent,
        None => UnitCgroup::Unknown,
    }
}

/// `cgroup.events` saying `populated 0` means no process is left in the
/// cgroup; `populated 1` means something still runs there. `None` when the
/// file does not say.
fn cgroup_empty_from_events(text: &str) -> Option<bool> {
    text.lines().find_map(|line| {
        let rest = line.strip_prefix("populated ")?;
        match rest.trim() {
            "0" => Some(true),
            "1" => Some(false),
            _ => None,
        }
    })
}

/// One `cgroup.events` read: verified empty, still populated, or (`None`)
/// unknown. Only `populated 0` and a removed cgroup (the kernel removes it
/// only once drained, so no process can be left inside) are empty; every
/// other read error (EACCES, EIO, a manager mid-update) and every text
/// without a `populated` line is unknown: wait on, red at the end.
fn cgroup_read_empty(read: &std::io::Result<String>) -> Option<bool> {
    match read {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some(true),
        Err(_) => None,
        Ok(text) => cgroup_empty_from_events(text),
    }
}

/// The `populated` line of `cgroup.events` decides the unit wait: 0 is
/// empty, 1 is not, anything else says nothing. Pure text, no manager.
#[test]
fn cgroup_events_populated_zero_reads_empty() {
    assert_eq!(
        cgroup_empty_from_events("populated 0\nfrozen 0\n"),
        Some(true)
    );
    assert_eq!(
        cgroup_empty_from_events("populated 1\nfrozen 0\n"),
        Some(false)
    );
    assert_eq!(cgroup_empty_from_events("frozen 0\n"), None);
    assert_eq!(cgroup_empty_from_events("populated \n"), None);
    assert_eq!(cgroup_empty_from_events(""), None);
}

/// Every error or missing answer is "not known", never "empty": a failed
/// `show`, a missing property, a denied or failed `cgroup.events` read and
/// a text without a `populated` line all read as unknown (the wait waits
/// on, and fails red at the end). Red if any of them read as empty.
#[test]
fn cgroup_unknowns_are_never_empty() {
    use std::io::{Error, ErrorKind};
    assert_eq!(
        unit_cgroup_from_show(false, "ControlGroup=/user.slice/x\nLoadState=loaded\n"),
        UnitCgroup::Unknown,
        "a failed show is unknown"
    );
    assert_eq!(
        unit_cgroup_from_show(true, "ControlGroup=\nLoadState=loaded\n"),
        UnitCgroup::Absent,
        "an explicitly empty group is verified: the unit has no cgroup"
    );
    assert_eq!(
        unit_cgroup_from_show(true, "LoadState=loaded\n"),
        UnitCgroup::Unknown,
        "a missing ControlGroup property is unknown"
    );
    assert_eq!(
        unit_cgroup_from_show(true, "ControlGroup=\nLoadState=not-found\n"),
        UnitCgroup::Absent,
        "only a verified not-found unit is absent"
    );
    assert_eq!(
        cgroup_read_empty(&Err(Error::new(ErrorKind::PermissionDenied, "EACCES"))),
        None,
        "a denied events read is unknown"
    );
    assert_eq!(
        cgroup_read_empty(&Err(Error::from_raw_os_error(5))),
        None,
        "a failed events read is unknown"
    );
    assert_eq!(
        cgroup_read_empty(&Err(Error::new(ErrorKind::NotFound, "gone"))),
        Some(true),
        "a removed cgroup is verified empty"
    );
    assert_eq!(
        cgroup_read_empty(&Ok("frozen 0\n".to_string())),
        None,
        "a text without a populated line is unknown"
    );
}

/// Wait until the unit's cgroup holds no process anymore. True when empty;
/// a verified-absent unit and a removed cgroup read as empty (nothing to
/// drain). Every unknown — a failed `show`, a denied or failed `events`
/// read, a text without a `populated` line — waits on, and fails red at the
/// deadline. Units are no descendants of the test (they hang below the user
/// manager), so their cgroup — not the descendant wait — is their lifetime
/// boundary.
fn wait_unit_cgroup_empty(unit: &str, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    // The unit's cgroup identity, retained once seen: the manager may
    // unload the unit mid-wait, and the retained path still answers (a
    // removed cgroup reads as empty; only verified answers do).
    let mut cgroup: Option<PathBuf> = None;
    loop {
        if cgroup.is_none() {
            match unit_cgroup(unit) {
                UnitCgroup::Present(path) => cgroup = Some(path),
                UnitCgroup::Absent => return true,
                UnitCgroup::Unknown => {}
            }
        }
        if let Some(dir) = &cgroup {
            match cgroup_read_empty(&std::fs::read_to_string(dir.join("cgroup.events"))) {
                Some(true) => return true,
                Some(false) => {}
                None => {}
            }
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

impl Drop for UnitGuard {
    fn drop(&mut self) {
        for service in &self.units {
            if !is_own_test_unit(service) {
                continue;
            }
            // Stop by the product's own way and look at the result: a failed
            // stop is a failed test, never thrown away. "Not loaded" reads
            // as quiet: a unit that is gone has no cgroup left to drain.
            let stopped = systemctl_bounded(&["stop", service], Duration::from_secs(30));
            let failed = match &stopped {
                Some(out) if out.status.success() => None,
                Some(out) if String::from_utf8_lossy(&out.stderr).contains("not loaded") => None,
                Some(out) => Some(format!(
                    "exit {}: {}",
                    out.status
                        .code()
                        .map(|code| code.to_string())
                        .unwrap_or_else(|| "signal".to_string()),
                    String::from_utf8_lossy(&out.stderr).trim()
                )),
                None => Some("timed out after 30s".to_string()),
            };
            if let Some(error) = failed {
                let message = format!(
                    "TESTLEFT-STOP stayup: `systemctl stop {service}` failed: {error}; \
                     a failed stop is a failed test, never thrown away"
                );
                if std::thread::panicking() {
                    eprintln!("{message}");
                } else {
                    panic!("{message}");
                }
                continue;
            }
            if !wait_unit_cgroup_empty(service, Duration::from_secs(60)) {
                let message = format!(
                    "TESTLEFT-LEFTOVER stayup: unit {service} still populates its cgroup 60s \
                     after the stop; a writer outlived its test"
                );
                if std::thread::panicking() {
                    eprintln!("{message}");
                } else {
                    panic!("{message}");
                }
            }
            let _ = systemctl_bounded(&["reset-failed", service], Duration::from_secs(30));
        }
        if let Some(home) = &self.home {
            for data in &self.data_dirs {
                let unit = runner_unit::resume_unit_path_for(home, data);
                let link = runner_unit::resume_wants_link_path_for(home, data);
                let _ = std::fs::remove_file(&link);
                let _ = std::fs::remove_file(&unit);
            }
        }
        // The folders go right after this guard: await every process that
        // still holds them (a unit's last write lands after `stop`
        // returns), or the folder comes back after its test had ended.
        for data in &self.data_dirs {
            let left = wefton_testkit::wait_for_holders_gone(data, Duration::from_secs(30));
            if !left.is_empty() {
                let message = format!(
                    "TESTLEFT-LEFTOVER stayup: {} holder(s) of {} survived the unit stop: {}",
                    left.len(),
                    data.display(),
                    left.iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join("; ")
                );
                if std::thread::panicking() {
                    eprintln!("{message}");
                } else {
                    panic!("{message}");
                }
            }
        }
    }
}

fn run_wefton(data: &Path, args: &[&str]) -> std::process::Output {
    wefton_testkit::command_from(wefton_bin())
        .args(args)
        .arg("--data-dir")
        .arg(data)
        .env("WEFTON_RUNNER_AUTO_START", "0")
        .output()
        .expect("run wefton")
}

fn run_wefton_with_home(home: &Path, data: &Path, args: &[&str]) -> std::process::Output {
    wefton_testkit::command_from(wefton_bin())
        .args(args)
        .arg("--data-dir")
        .arg(data)
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("WEFTON_RUNNER_AUTO_START", "0")
        .output()
        .expect("run wefton")
}

fn open_project(data: &Path, name: &str) -> String {
    use wefton_foundation::core_error::JsonValue;
    open_project_with_limits(data, name, JsonValue::Object(Default::default()))
}

fn open_project_with_limits(
    data: &Path,
    name: &str,
    limits: wefton_foundation::core_error::JsonValue,
) -> String {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    use wefton_state_ports::store::{InsertRecord, StorePort};
    let id = format!(
        "project_{}",
        &wefton_foundation::sha256_hex(name.as_bytes())[..32]
    );
    let repo = data.join(format!("repo-{name}"));
    let engine = data.join("engine");
    std::fs::create_dir_all(&repo).unwrap();
    if !engine.exists() {
        std::fs::write(&engine, b"").unwrap();
    }
    let out = wefton_testkit::command_from("git")
        .args(["init", "-q"])
        .current_dir(&repo)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let root_store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: data.to_path_buf(),
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 0,
        });
    let sandbox = JsonValue::Object(
        [
            ("runtime".into(), JsonValue::String("bubblewrap".into())),
            (
                "executable".into(),
                JsonValue::String(engine.to_str().unwrap().into()),
            ),
            ("image".into(), JsonValue::String("name:tag".into())),
            ("network".into(), JsonValue::String("none".into())),
        ]
        .into(),
    );
    root_store
        .insert(
            "projects",
            &InsertRecord {
                id: id.clone(),
                fields: [
                    ("name".into(), JsonValue::String(name.to_string())),
                    (
                        "repo".into(),
                        JsonValue::String(repo.to_str().unwrap().into()),
                    ),
                    (
                        "policy".into(),
                        JsonValue::Object(
                            [("sandbox".into(), sandbox), ("limits".into(), limits)].into(),
                        ),
                    ),
                    (
                        "policyRevision".into(),
                        JsonValue::Number(JsonNumber::Unsigned(1)),
                    ),
                    (
                        "createdAt".into(),
                        JsonValue::String("2026-01-01T00:00:00.000Z".into()),
                    ),
                ]
                .into(),
            },
        )
        .expect("seed project");
    id
}

fn open_project_store(data: &Path, project: &str) -> wefton_storage::st_store::FileStore {
    wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
        dir: data.join("projects").join(project),
        lock_timeout: Duration::from_secs(10),
        max_cache_bytes: 0,
    })
}

fn seed_leader_and_task(data: &Path, project: &str) {
    let db = open_project_store(data, project);
    let _ = wefton_state_ports::store::StorePort::insert(
        &db,
        "agents",
        &wefton_state_ports::store::InsertRecord {
            id: "leader-1".into(),
            fields: [
                (
                    "projectId".into(),
                    wefton_foundation::core_error::JsonValue::String(project.into()),
                ),
                (
                    "role".into(),
                    wefton_foundation::core_error::JsonValue::String("leader".into()),
                ),
                (
                    "status".into(),
                    wefton_foundation::core_error::JsonValue::String("IDLE".into()),
                ),
            ]
            .into(),
        },
    );
    let _ = wefton_state_ports::store::StorePort::insert(
        &db,
        "tasks",
        &wefton_state_ports::store::InsertRecord {
            id: "task-open-1".into(),
            fields: [
                (
                    "projectId".into(),
                    wefton_foundation::core_error::JsonValue::String(project.into()),
                ),
                (
                    "state".into(),
                    wefton_foundation::core_error::JsonValue::String("IN_PROGRESS".into()),
                ),
                (
                    "title".into(),
                    wefton_foundation::core_error::JsonValue::String("stayup open task".into()),
                ),
            ]
            .into(),
        },
    );
}

/// Needs the `test-runtime` hooks in the driven binary (it answers the
/// planted `WEFTON_TEST_SYSTEMCTL` only then; without them the real
/// manager is asked and no program difference is reported), so the test
/// exists only with it.
#[cfg(feature = "test-runtime")]
#[test]
fn runner_program_difference_is_reported_by_status_and_doctor() {
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;
    struct Child(std::process::Child);
    impl Drop for Child {
        fn drop(&mut self) {
            assert!(self.0.id() > 1);
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let tmp = TempDir::new().unwrap();
    let data = tmp.path().join("data");
    std::fs::create_dir(&data).unwrap();
    let project = open_project(&data, "update-program-notice");
    let runtime = tmp.path().join("runtime");
    std::fs::create_dir(&runtime).unwrap();
    let _socket = UnixListener::bind(runtime.join("bus")).unwrap();
    let child = Child(
        std::process::Command::new("/bin/sleep")
            .arg("120")
            .spawn()
            .unwrap(),
    );
    let systemctl = tmp.path().join("systemctl");
    std::fs::write(&systemctl, format!("#!/bin/sh\nprintf '%s\\n' 'LoadState=loaded' 'ActiveState=active' 'SubState=running' 'MainPID={}'\n", child.0.id())).unwrap();
    std::fs::set_permissions(&systemctl, std::fs::Permissions::from_mode(0o700)).unwrap();
    for args in [
        &["status", "--json"][..],
        &["status", "--human"][..],
        &["doctor", "--no-canary"][..],
    ] {
        let output = wefton_testkit::command_from(wefton_bin())
            .args(args)
            .arg("--data-dir")
            .arg(&data)
            .env("WEFTON_TEST_SYSTEMCTL", &systemctl)
            .env("WEFTON_TEST_XDG_RUNTIME_DIR", &runtime)
            .env("WEFTON_DOCTOR_DNS_HOST", "127.0.0.1")
            .env("WEFTON_RUNNER_AUTO_START", "0")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains(&project) && stdout.contains("different executable"),
            "{args:?}: {output:?}"
        );
    }
}

fn read_leader_notices(data: &Path, project: &str) -> Vec<String> {
    let db = open_project_store(data, project);
    let store = wefton_state_ports::store::StorePort::list(&db, "runner-escalation", &|row| {
        row.id.starts_with(&format!("{project}:"))
    })
    .unwrap_or_default();
    store
        .into_iter()
        .filter_map(|row| match row.fields.get("text") {
            Some(wefton_foundation::core_error::JsonValue::String(text)) => Some(text.clone()),
            _ => None,
        })
        .collect()
}

fn verified_kill_sigkill(pid: u32, started: u64, needle: &str) {
    assert!(pid >= 2, "refusing to signal pid {pid}");
    assert_ne!(pid, std::process::id(), "refusing to signal self");
    // Pinned: the pidfd opens first and steers the signal and the wait, so
    // a number reused between discovery and kill hits nobody else.
    wefton_testkit::testproc::kill9_pinned(pid, started, needle);
}

/// The start time of a just-discovered pid, for the pinned kills below. A
/// pid that is already gone at discovery breaks the premise loudly.
fn discovered_started(pid: u32, what: &str) -> u64 {
    wefton_testkit::testproc::starttime_of(pid)
        .unwrap_or_else(|| panic!("{what} pid {pid} is already gone at discovery"))
}

#[test]
fn real_iso_daemon_crash_restarts_under_user_unit_and_notices_leader() {
    if !has_user_manager() {
        eprintln!("SKIP real_iso_stayup: no systemd user manager");
        return;
    }
    let tmp = wefton_testkit::ForceTempDir::named("stayup").unwrap();
    let data = tmp.path().canonicalize().unwrap();
    let name = format!("stayup-crash-{}", std::process::id());
    let mut guard = UnitGuard {
        units: Vec::new(),
        data_dirs: vec![data.clone()],
        home: None,
    };

    let project = open_project(&data, &name);
    let service = runner_unit::runner_service_name(&data, &project);
    guard.units.push(service.clone());
    seed_leader_and_task(&data, &project);

    let start = run_wefton(
        &data,
        &[
            "runner",
            "start",
            "--project",
            &project,
            "--actor",
            "human:stayup",
            "--interval",
            "1",
        ],
    );
    assert!(
        start.status.success(),
        "runner start failed: {}",
        String::from_utf8_lossy(&start.stderr)
    );

    let status_out = run_wefton(
        &data,
        &["runner", "status", "--project", &project, "--json"],
    );
    assert!(status_out.status.success(), "{status_out:?}");
    let status: serde_json::Value = serde_json::from_slice(&status_out.stdout).unwrap();
    let pid1 = status["daemon"]["pid"].as_u64().expect("daemon pid") as u32;
    assert_eq!(status["unit"]["killMode"].as_str(), Some("process"));
    assert_eq!(status["unit"]["activeState"].as_str(), Some("active"));
    let pid1_started = discovered_started(pid1, "daemon");

    verified_kill_sigkill(pid1, pid1_started, &project);

    let deadline = Instant::now() + Duration::from_secs(60);
    let mut pid2 = None;
    while Instant::now() < deadline {
        if let Some(show) = systemctl_show(&service, &["ActiveState", "MainPID", "NRestarts"]) {
            let active = prop_value(&show, "ActiveState");
            let main_pid = prop_value(&show, "MainPID").and_then(|v| v.parse::<u32>().ok());
            let restarts = prop_value(&show, "NRestarts").and_then(|v| v.parse::<u32>().ok());
            if active == Some("active")
                && restarts.is_some_and(|n| n >= 1)
                && main_pid.is_some_and(|p| p >= 2 && p != pid1)
            {
                pid2 = main_pid;
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    let pid2 = pid2.expect("daemon did not restart under user unit");
    assert_ne!(pid1, pid2);

    // Wait briefly for the restarted daemon to claim and write the recovery notice.
    let notice_deadline = Instant::now() + Duration::from_secs(60);
    let mut notices = Vec::new();
    while Instant::now() < notice_deadline {
        notices = read_leader_notices(&data, &project);
        if notices.iter().any(|t| t.contains("runner_recovered")) {
            break;
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    let recovered: Vec<&String> = notices
        .iter()
        .filter(|t| t.contains("runner_recovered"))
        .collect();
    assert_eq!(
        recovered.len(),
        1,
        "expected ONE recovery notice: {notices:?}"
    );
    assert!(
        recovered[0].contains("task-open-1"),
        "recovery notice should name open task: {}",
        recovered[0]
    );

    let stop = run_wefton(
        &data,
        &[
            "runner",
            "stop",
            "--project",
            &project,
            "--actor",
            "human:stayup",
        ],
    );
    assert!(
        stop.status.success(),
        "runner stop failed: {}",
        String::from_utf8_lossy(&stop.stderr)
    );
}

#[test]
fn real_iso_running_child_survives_daemon_crash() {
    if !has_user_manager() {
        eprintln!("SKIP real_iso_stayup: no systemd user manager");
        return;
    }
    let tmp = wefton_testkit::ForceTempDir::named("stayup").unwrap();
    let data = tmp.path().canonicalize().unwrap();
    let project = format!("stayup-survive-{}", std::process::id());
    let service = runner_unit::runner_service_name(&data, &project);
    let child_pid_file = data.join("child.pid");
    // A stand-in agent turn: launched the way turns launch (its own
    // transient scope, like `wefton-bwrap-*`), with a full name unique to
    // this test run, stopped by that full name at the end.
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let scope = format!(
        "wefton-bwrap-{}-stayup-{:x}.scope",
        std::process::id(),
        nanos
    );
    let _guard = UnitGuard {
        units: vec![service.clone(), scope.clone()],
        data_dirs: vec![data.clone()],
        home: None,
    };
    // The daemon's main process starts the turn in its own scope (as a
    // turn spawn does: `--scope --unit=<bare name>`), then idles as the
    // daemon. Scopes report no MainPID, so the turn writes its own pid.
    let bare = scope.strip_suffix(".scope").unwrap_or(&scope);
    // Give both execs a private argv[0]. A generic sleep is never a
    // sufficient identity, even when its PID appeared in a status file.
    std::fs::create_dir(data.join("daemon")).unwrap();
    std::fs::create_dir(data.join("turn")).unwrap();
    let daemon = data.join("daemon/sleep");
    let turn = data.join("turn/sleep");
    std::os::unix::fs::symlink("/bin/sleep", &daemon).unwrap();
    std::os::unix::fs::symlink("/bin/sleep", &turn).unwrap();
    let turn_script = data.join("turn.sh");
    std::fs::write(&turn_script, "echo $$ > \"$1\"\nexec \"$2\" 3600\n").unwrap();
    let script = format!(
        r#"{} --user --scope --unit={} --collect --quiet -- /bin/sh "$1" "$2" "$3" & exec "$4" 3600"#,
        runner_unit::SYSTEMD_RUN,
        bare
    );
    let request = ProcessSpawnRequest {
        command: "/bin/sh".into(),
        argv: vec![
            "-c".into(),
            script,
            "stand-in".into(),
            turn_script.to_str().unwrap().into(),
            child_pid_file.to_str().unwrap().into(),
            turn.to_str().unwrap().into(),
            daemon.to_str().unwrap().into(),
        ],
        cwd: data.clone(),
        environment: Default::default(),
        controls: SpawnControls::none(),
        deadline: wefton_contracts::platform_records::PlatformDeadline {
            operation_id: "stayup-survive".into(),
            phase: "spawn".into(),
            remaining_ms: 10_000,
            absolute_not_after_utc: None,
            clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
        },
    };
    let started = runner_unit::start_runner_unit(&data, &project, &request)
        .expect("start unit")
        .expect("user manager available");
    let wait_file = Instant::now() + Duration::from_secs(60);
    while !child_pid_file.exists() && Instant::now() < wait_file {
        std::thread::sleep(Duration::from_millis(50));
    }
    // The turn really lives in its own scope, not in the daemon's unit:
    // the scope is active, and the turn's cgroup names the scope.
    let scope_up = Instant::now() + Duration::from_secs(60);
    let mut scoped = false;
    while Instant::now() < scope_up {
        let out = systemctl_bounded(
            &["show", &scope, "--property=ActiveState"],
            Duration::from_secs(10),
        )
        .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        if out.status.success() && prop_value(&text, "ActiveState") == Some("active") {
            scoped = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(scoped, "stand-in turn scope must be active");
    let child_pid: u32 = std::fs::read_to_string(&child_pid_file)
        .expect("turn pid file")
        .trim()
        .parse()
        .expect("turn pid number");
    assert!(child_pid >= 2);
    let cgroup = std::fs::read_to_string(format!("/proc/{child_pid}/cgroup")).unwrap_or_default();
    assert!(
        cgroup.trim_end().ends_with(&format!("/{scope}")),
        "turn {child_pid} must live in its own scope, cgroup: {cgroup:?}"
    );

    verified_kill_sigkill(
        started.pid,
        discovered_started(started.pid, "stand-in daemon"),
        daemon.to_str().unwrap(),
    );

    std::thread::sleep(Duration::from_secs(2));
    assert!(
        Path::new(&format!("/proc/{child_pid}")).exists(),
        "running turn {child_pid} must survive daemon crash under KillMode=process"
    );
    // Clean up only the turn we spawned, after verifying pid >= 2 and cmdline.
    verified_kill_sigkill(
        child_pid,
        discovered_started(child_pid, "stand-in turn"),
        turn.to_str().unwrap(),
    );
    let _ = runner_unit::stop_runner_unit(&data, &project);
}

#[test]
fn real_iso_five_crashes_in_a_row_stop_with_leader_notice() {
    if !has_user_manager() {
        eprintln!("SKIP real_iso_stayup: no systemd user manager");
        return;
    }
    let tmp = wefton_testkit::ForceTempDir::named("stayup").unwrap();
    let data = tmp.path().canonicalize().unwrap();
    let name = format!("stayup-five-{}", std::process::id());
    let mut guard = UnitGuard {
        units: Vec::new(),
        data_dirs: vec![data.clone()],
        home: None,
    };
    let project = open_project(&data, &name);
    let service = runner_unit::runner_service_name(&data, &project);
    guard.units.push(service.clone());
    seed_leader_and_task(&data, &project);

    let wrapper = data.join("fail-once.sh");
    std::fs::write(&wrapper, "#!/bin/sh\nexit 1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o700)).unwrap();
    }

    let wefton = wefton_bin();
    let unit = runner_unit::runner_unit_name(&data, &project);
    let stop_post = format!(
        "\"{}\" runner unit-stopped --project \"{}\" --actor \"human:runner\" --data-dir \"{}\"",
        wefton.display(),
        project,
        data.display()
    );
    let status = user_manager_command(runner_unit::SYSTEMD_RUN)
        .args([
            "--user",
            &format!("--unit={unit}"),
            "--quiet",
            "--no-ask-password",
            "--property=Restart=on-failure",
            "--property=RestartSec=1s",
            "--property=RestartSteps=4",
            "--property=RestartMaxDelaySec=4s",
            "--property=StartLimitIntervalSec=60",
            "--property=StartLimitBurst=5",
            "--property=KillMode=process",
            &format!("--property=ExecStopPost={stop_post}"),
            "--",
            wrapper.to_str().unwrap(),
        ])
        .status()
        .expect("systemd-run");
    assert!(status.success());

    let deadline = Instant::now() + Duration::from_secs(60);
    let mut failed = false;
    while Instant::now() < deadline {
        if let Some(show) = systemctl_show(&service, &["ActiveState", "SubState", "NRestarts"])
            && prop_value(&show, "ActiveState") == Some("failed")
            && prop_value(&show, "SubState") == Some("failed")
        {
            failed = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    assert!(
        failed,
        "unit must stop in failed state after 5 crashes in a row"
    );

    let notices = read_leader_notices(&data, &project);
    assert!(
        notices
            .iter()
            .any(|t| t.contains("restart_limit") && t.contains("5")),
        "expected restart_limit leader notice after 5 crashes: {notices:?}"
    );
}

#[test]
fn real_iso_runner_resume_starts_wanted_only() {
    if !has_user_manager() {
        eprintln!("SKIP real_iso_stayup: no systemd user manager");
        return;
    }
    let tmp = wefton_testkit::ForceTempDir::named("stayup").unwrap();
    let data = tmp.path().canonicalize().unwrap();
    let run_name = format!("stayup-run-{}", std::process::id());
    let stop_name = format!("stayup-stop-{}", std::process::id());
    let mut guard = UnitGuard {
        units: Vec::new(),
        data_dirs: vec![data.clone()],
        home: None,
    };
    let want_run = open_project(&data, &run_name);
    let want_stop = open_project(&data, &stop_name);
    guard
        .units
        .push(runner_unit::runner_service_name(&data, &want_run));
    guard
        .units
        .push(runner_unit::runner_service_name(&data, &want_stop));

    // Mark want_stop as intentionally stopped.
    let stop = run_wefton(
        &data,
        &[
            "runner",
            "stop",
            "--project",
            &want_stop,
            "--actor",
            "human:stayup",
        ],
    );
    assert!(stop.status.success(), "{stop:?}");

    let resume = run_wefton(&data, &["runner", "resume", "--json"]);
    assert!(
        resume.status.success(),
        "resume failed: {}",
        String::from_utf8_lossy(&resume.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&resume.stdout).unwrap();
    let started: Vec<&str> = json["started"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    let skipped: Vec<&str> = json["skippedStopped"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(started.contains(&want_run.as_str()), "json={json}");
    assert!(skipped.contains(&want_stop.as_str()), "json={json}");

    let _ = run_wefton(
        &data,
        &[
            "runner",
            "stop",
            "--project",
            &want_run,
            "--actor",
            "human:stayup",
        ],
    );
}

#[test]
fn real_iso_start_at_login_setting_and_uninstall_ownership() {
    let tmp = wefton_testkit::ForceTempDir::named("stayup").unwrap();
    let home = tmp.path().join("home");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&data).unwrap();
    let data = data.canonicalize().unwrap();
    let _guard = UnitGuard {
        units: vec![],
        data_dirs: vec![data.clone()],
        home: Some(home.clone()),
    };

    // Mark data dir as made by wefton (same format as data_mark.rs).
    std::fs::write(
        data.join(".wefton-made"),
        format!("wefton-data 1\n{}\n", data.display()),
    )
    .unwrap();

    let on = run_wefton_with_home(
        &home,
        &data,
        &[
            "settings",
            "set",
            "runner.start_at_login",
            "true",
            "--actor",
            "human:stayup",
        ],
    );
    assert!(on.status.success(), "enable failed: {on:?}");
    let unit = runner_unit::resume_unit_path_for(&home, &data);
    let link = runner_unit::resume_wants_link_path_for(&home, &data);
    assert!(
        unit.is_file(),
        "resume unit should exist at {}",
        unit.display()
    );
    assert!(
        link.is_symlink(),
        "wants link should exist at {}",
        link.display()
    );

    // Uninstall plan includes owned resume unit and link.
    let plan_out = run_wefton_with_home(&home, &data, &["uninstall", "--json"]);
    assert!(plan_out.status.success(), "{plan_out:?}");
    let plan: serde_json::Value = serde_json::from_slice(&plan_out.stdout).unwrap();
    let kinds: Vec<&str> = plan["remove"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item["kind"].as_str())
        .collect();
    assert!(kinds.contains(&"resume_unit"), "plan={plan}");
    assert!(kinds.contains(&"resume_unit_link"), "plan={plan}");

    // Turning setting off removes the unit and link.
    let off = run_wefton_with_home(
        &home,
        &data,
        &[
            "settings",
            "set",
            "runner.start_at_login",
            "false",
            "--actor",
            "human:stayup",
        ],
    );
    assert!(off.status.success(), "disable failed: {off:?}");
    assert!(!unit.exists(), "resume unit should be removed");
    assert!(!link.exists(), "wants link should be removed");

    // Tampered/foreign file at the unit path is left alone by uninstall.
    std::fs::create_dir_all(unit.parent().unwrap()).unwrap();
    std::fs::write(&unit, "[Unit]\nDescription=foreign\n").unwrap();
    let tampered_plan = run_wefton_with_home(&home, &data, &["uninstall", "--json"]);
    assert!(tampered_plan.status.success(), "{tampered_plan:?}");
    let tampered: serde_json::Value = serde_json::from_slice(&tampered_plan.stdout).unwrap();
    let left: Vec<&str> = tampered["leftOver"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item["path"].as_str())
        .collect();
    assert!(
        left.iter().any(|p| p == &unit.display().to_string()),
        "foreign unit must be left alone: {tampered}"
    );
}

#[test]
fn real_iso_rvstayup_parallel_starts_leave_one_runner() {
    let mut lost = Vec::new();
    for round in 0..10u64 {
        let tmp = wefton_testkit::ForceTempDir::named("stayup").unwrap();
        let data = tmp.path().canonicalize().unwrap();
        let project = open_project(
            &data,
            &format!("rvstayup-par-{}-{round}", std::process::id()),
        );
        let service = runner_unit::runner_service_name(&data, &project);
        let _guard = UnitGuard {
            units: vec![service.clone()],
            data_dirs: vec![data.clone()],
            home: None,
        };
        let handles: Vec<_> = (0..3u64)
            .map(|n| {
                let data = data.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(n * (20 + round * 30)));
                    let out = run_wefton(&data, &["runner", "resume", "--json"]);
                    String::from_utf8_lossy(&out.stdout).trim().to_string()
                })
            })
            .collect();
        let outs: Vec<String> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        let deadline = Instant::now() + Duration::from_secs(60);
        while !daemon_alive_and_pid(&data, &project).0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(100));
        }
        // Observe whether concurrent starts leave the runner alive.
        std::thread::sleep(Duration::from_secs(4));
        let status = run_wefton(
            &data,
            &["runner", "status", "--project", &project, "--json"],
        );
        let status: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
        let alive = status["daemon"]["alive"].as_bool() == Some(true);
        eprintln!(
            "RV round={round} alive={alive} daemon={} unit={} outs={outs:?}",
            status["daemon"], status["unit"]
        );
        if !alive {
            lost.push(round);
        }
    }
    assert!(
        lost.is_empty(),
        "no runner left after parallel starts in rounds {lost:?}"
    );
}

#[test]
fn real_iso_rvstayup_computer_restart_tells_the_leader_once() {
    let tmp = wefton_testkit::ForceTempDir::named("stayup").unwrap();
    let data = tmp.path().canonicalize().unwrap();
    let project = open_project(&data, &format!("rvstayup-boot-{}", std::process::id()));
    let service = runner_unit::runner_service_name(&data, &project);
    let _guard = UnitGuard {
        units: vec![service.clone()],
        data_dirs: vec![data.clone()],
        home: None,
    };
    seed_leader_and_task(&data, &project);
    let first = run_wefton(&data, &["runner", "resume", "--json"]);
    assert!(first.status.success(), "{first:?}");
    let deadline = Instant::now() + Duration::from_secs(60);
    while !daemon_alive_and_pid(&data, &project).0 {
        assert!(Instant::now() < deadline, "initial runner did not start");
        std::thread::sleep(Duration::from_millis(100));
    }
    // Simulate shutdown for this fixture alone.
    let down = systemctl_bounded(&["stop", &service], Duration::from_secs(30)).unwrap();
    assert!(down.status.success(), "{down:?}");
    // What the login unit runs afterwards.
    let again = run_wefton(&data, &["runner", "resume", "--json"]);
    eprintln!(
        "RV resume after restart: {}",
        String::from_utf8_lossy(&again.stdout)
    );
    let deadline = Instant::now() + Duration::from_secs(60);
    while !daemon_alive_and_pid(&data, &project).0
        || read_leader_notices(&data, &project).is_empty()
    {
        assert!(Instant::now() < deadline, "runner restart did not settle");
        std::thread::sleep(Duration::from_millis(100));
    }
    // Keep the observation window for a duplicate restart notice.
    std::thread::sleep(Duration::from_secs(4));
    let status = run_wefton(
        &data,
        &["runner", "status", "--project", &project, "--json"],
    );
    let status: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(status["daemon"]["alive"].as_bool(), Some(true), "{status}");
    let notices = read_leader_notices(&data, &project);
    assert_eq!(
        notices.len(),
        1,
        "expected ONE notice after a restart: {notices:?}"
    );
}

/// One round's resume outcome: exactly one project, so exactly one bucket.
fn resume_buckets(out: &str) -> (usize, usize, usize, usize) {
    let json: serde_json::Value = serde_json::from_str(out).unwrap_or_default();
    let len = |key: &str| json[key].as_array().map(|a| a.len()).unwrap_or(99);
    (
        len("started"),
        len("alreadyRunning"),
        len("skippedStopped"),
        len("failed"),
    )
}

fn daemon_alive_and_pid(data: &Path, project: &str) -> (bool, u64) {
    let status = run_wefton(data, &["runner", "status", "--project", project, "--json"]);
    if !status.status.success() {
        return (false, 0);
    }
    let status: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap_or_default();
    (
        status["daemon"]["alive"].as_bool() == Some(true),
        status["daemon"]["pid"].as_u64().unwrap_or(0),
    )
}

#[test]
fn real_iso_parallel_two_starts_leave_exactly_one_runner() {
    if !has_user_manager() {
        eprintln!("SKIP real_iso_stayup: no systemd user manager");
        return;
    }
    // 50 rounds of two starts 0 to 400 ms apart: starting is one step
    // under one lock, so always exactly one runner, one "started" and one
    // "already running" — never no runner, never two.
    let mut bad = Vec::new();
    for round in 0..50u64 {
        let tmp = wefton_testkit::ForceTempDir::named("stayup").unwrap();
        let data = tmp.path().canonicalize().unwrap();
        let project = open_project(&data, &format!("stayup-p2-{}-{round}", std::process::id()));
        let service = runner_unit::runner_service_name(&data, &project);
        let _guard = UnitGuard {
            units: vec![service.clone()],
            data_dirs: vec![data.clone()],
            home: None,
        };
        let gap_ms = (std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
            % 401) as u64;
        let first = {
            let data = data.clone();
            std::thread::spawn(move || {
                let out = run_wefton(&data, &["runner", "resume", "--json"]);
                String::from_utf8_lossy(&out.stdout).trim().to_string()
            })
        };
        std::thread::sleep(Duration::from_millis(gap_ms));
        let second = {
            let data = data.clone();
            std::thread::spawn(move || {
                let out = run_wefton(&data, &["runner", "resume", "--json"]);
                String::from_utf8_lossy(&out.stdout).trim().to_string()
            })
        };
        let a = first.join().unwrap();
        let b = second.join().unwrap();
        // Both resumes waited for the claim under the start lock, so the
        // runner is up; poll briefly only to absorb scheduling lag.
        let deadline = Instant::now() + Duration::from_secs(60);
        let (mut alive, mut pid) = (false, 0);
        while Instant::now() < deadline {
            (alive, pid) = daemon_alive_and_pid(&data, &project);
            if alive && pid > 1 {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let (a_s, a_r, a_k, a_f) = resume_buckets(&a);
        let (b_s, b_r, b_k, b_f) = resume_buckets(&b);
        let one_started = (a_s == 1 && b_r == 1) || (b_s == 1 && a_r == 1);
        if !(alive && pid > 1) || !one_started || a_k + b_k + a_f + b_f != 0 {
            bad.push(format!(
                "round={round} gap_ms={gap_ms} alive={alive} pid={pid} a={a} b={b}"
            ));
        }
        let _ = run_wefton(
            &data,
            &[
                "runner",
                "stop",
                "--project",
                &project,
                "--actor",
                "human:stayup",
            ],
        );
    }
    assert!(
        bad.is_empty(),
        "parallel starts left no (or two) runners:\n{}",
        bad.join("\n")
    );
}

#[test]
fn real_iso_parallel_three_starts_and_a_stop_end_stopped() {
    if !has_user_manager() {
        eprintln!("SKIP real_iso_stayup: no systemd user manager");
        return;
    }
    // The same with three starts and one stop racing: the stop wins in the
    // end (resume never revives a stopped wish), no runner is left, and no
    // start ever stops a unit another start has just made.
    let mut bad = Vec::new();
    for round in 0..50u64 {
        let tmp = wefton_testkit::ForceTempDir::named("stayup").unwrap();
        let data = tmp.path().canonicalize().unwrap();
        let project = open_project(&data, &format!("stayup-p3s-{}-{round}", std::process::id()));
        let service = runner_unit::runner_service_name(&data, &project);
        let _guard = UnitGuard {
            units: vec![service.clone()],
            data_dirs: vec![data.clone()],
            home: None,
        };
        let base = (std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
            % 401) as u64;
        let fire = |data: PathBuf, at_ms: u64, args: Vec<String>| {
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(at_ms));
                let refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
                run_wefton(&data, &refs)
            })
        };
        let starts: Vec<_> = [0, base % 201, base]
            .into_iter()
            .map(|at| {
                fire(
                    data.clone(),
                    at,
                    vec!["runner".into(), "resume".into(), "--json".into()],
                )
            })
            .collect();
        let stop = fire(
            data.clone(),
            (base * 2) % 401,
            vec![
                "runner".into(),
                "stop".into(),
                "--project".into(),
                project.clone(),
                "--actor".into(),
                "human:stayup".into(),
            ],
        );
        for handle in starts {
            let _ = handle.join().unwrap();
        }
        let _ = stop.join().unwrap();
        // Settle: a stop during a start may need one more stop to land the
        // wish after the starter's retry; the end state must be stopped.
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut settled = false;
        while Instant::now() < deadline {
            let (alive, _) = daemon_alive_and_pid(&data, &project);
            let show = systemctl_show(&service, &["ActiveState"]);
            let inactive = show
                .as_deref()
                .map(|text| {
                    prop_value(text, "ActiveState").is_none_or(|state| {
                        !matches!(
                            state,
                            "active" | "activating" | "reloading" | "deactivating"
                        )
                    })
                })
                .unwrap_or(true);
            if !alive && inactive {
                settled = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        if !settled {
            let (alive, pid) = daemon_alive_and_pid(&data, &project);
            bad.push(format!("round={round} alive={alive} pid={pid}"));
        }
        // Leave nothing behind whatever interleaved.
        let _ = run_wefton(
            &data,
            &[
                "runner",
                "stop",
                "--project",
                &project,
                "--actor",
                "human:stayup",
            ],
        );
    }
    assert!(
        bad.is_empty(),
        "stop did not win in rounds:\n{}",
        bad.join("\n")
    );
}

/// Needs the `test-runtime` hooks in the driven binary (it injects the
/// planted `WEFTON_TEST_EXTRA_SYSTEMD_PROPS` only then; without them no
/// property is refused and no fallback is logged), so the test exists
/// only with it.
#[cfg(feature = "test-runtime")]
#[test]
fn real_iso_start_with_invented_property_starts_without_it() {
    if !has_user_manager() {
        eprintln!("SKIP real_iso_stayup: no systemd user manager");
        return;
    }
    // An invented property the real manager refuses: the start is tried
    // again without the optional ones, says so, and the runner holds.
    let tmp = wefton_testkit::ForceTempDir::named("stayup").unwrap();
    let data = tmp.path().canonicalize().unwrap();
    let project = open_project(&data, &format!("stayup-inv-{}", std::process::id()));
    let service = runner_unit::runner_service_name(&data, &project);
    let _guard = UnitGuard {
        units: vec![service.clone()],
        data_dirs: vec![data.clone()],
        home: None,
    };
    let out = wefton_testkit::command_from(wefton_bin())
        .args([
            "runner",
            "start",
            "--project",
            &project,
            "--actor",
            "human:stayup",
            "--interval",
            "1",
        ])
        .arg("--data-dir")
        .arg(&data)
        .env("WEFTON_RUNNER_AUTO_START", "0")
        .env("WEFTON_TEST_EXTRA_SYSTEMD_PROPS", "X-Wefton-Invented-9=1")
        .output()
        .expect("run wefton");
    assert!(
        out.status.success(),
        "start with invented property failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("without them"),
        "the fallback must say so in the log: {stderr}"
    );
    let (alive, pid) = daemon_alive_and_pid(&data, &project);
    assert!(alive && pid > 1, "the runner must hold the project");
    let stop = run_wefton(
        &data,
        &[
            "runner",
            "stop",
            "--project",
            &project,
            "--actor",
            "human:stayup",
        ],
    );
    assert!(stop.status.success(), "{stop:?}");
}

// --- One test per fault of the stayup review, plus one per follow-up
// repair. Every test drives the installed `wefton` binary under the real
// user manager (except the detached one, which proves the manager-less
// path), and every test lists our units before and after, also on failure
// (the log guard prints from `Drop`; the explicit assert at each end names
// only our own units, so parallel tests cannot disturb it).

fn idle_limits(minutes: u64) -> wefton_foundation::core_error::JsonValue {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    JsonValue::Object(
        [(
            "runner".to_string(),
            JsonValue::Object(
                [(
                    "idle_exit_minutes".to_string(),
                    JsonValue::Number(JsonNumber::Unsigned(minutes)),
                )]
                .into(),
            ),
        )]
        .into(),
    )
}

fn run_wefton_with_envs(data: &Path, args: &[&str], envs: &[(&str, &str)]) -> std::process::Output {
    let mut cmd = wefton_testkit::command_from(wefton_bin());
    cmd.args(args).arg("--data-dir").arg(data);
    cmd.env("WEFTON_RUNNER_AUTO_START", "0");
    for (key, value) in envs {
        cmd.env(key, value);
    }
    cmd.output().expect("run wefton")
}

/// Signal our own verified daemon: the pid is one this test read from the
/// runner's own status with its start time, it is never 0, 1 or self, and
/// its command line must still name our project. The pidfd opens first and
/// steers the signal, so a reused number is refused, never signalled.
/// Returns false when the process is already gone (a freeze that missed its
/// window); nothing is signalled then. A live process that fails the needle
/// still panics.
fn signal_verified(pid: u32, started: u64, needle: &str, sig: libc::c_int) -> bool {
    assert!(pid >= 2, "refusing to signal pid {pid}");
    assert_ne!(pid, std::process::id(), "refusing to signal self");
    match wefton_testkit::testproc::signal_pinned(
        &wefton_testkit::testproc::LiveProcTable,
        pid,
        started,
        needle,
        sig,
        Duration::ZERO,
    ) {
        wefton_testkit::testproc::SignalOutcome::Signalled => true,
        wefton_testkit::testproc::SignalOutcome::AlreadyGone => false,
        wefton_testkit::testproc::SignalOutcome::Refused(why) => {
            panic!("refusing to signal pid {pid}: {why}")
        }
        wefton_testkit::testproc::SignalOutcome::Survived => {
            panic!("pid {pid} survives signal {sig}")
        }
    }
}

fn wait_pid_gone(pid: u32, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Path::new(&format!("/proc/{pid}")).exists() {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    true
}

fn control_fields_of(
    db: &wefton_storage::st_store::FileStore,
    project: &str,
) -> Option<std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>> {
    use wefton_state_ports::store::StorePort;
    db.get("runner-control", project)
        .unwrap_or(None)
        .map(|row| row.fields)
}

fn field_text(
    fields: &std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
    key: &str,
) -> Option<String> {
    match fields.get(key) {
        Some(wefton_foundation::core_error::JsonValue::String(text)) => Some(text.clone()),
        _ => None,
    }
}

/// Query only the exact fixture name, even for diagnostics.
fn list_own_units(names: &[String]) -> Option<Vec<String>> {
    assert!(!names.is_empty() && names.iter().all(|name| is_own_test_unit(name)));
    let mut args = vec!["list-units", "--all", "--no-legend", "--plain"];
    args.extend(names.iter().map(String::as_str));
    let out = systemctl_bounded(&args, Duration::from_secs(10))?;
    out.status.success().then(|| {
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|line| line.split_whitespace().next())
            .filter(|name| names.iter().any(|expected| expected == name))
            .map(str::to_string)
            .collect()
    })
}

struct UnitListLog(String);

impl UnitListLog {
    fn new(service: &str) -> Self {
        let log = Self(service.to_owned());
        eprintln!(
            "{service} before: {:?}",
            list_own_units(std::slice::from_ref(&log.0))
        );
        log
    }
}

impl Drop for UnitListLog {
    fn drop(&mut self) {
        eprintln!(
            "{} after: {:?}",
            self.0,
            list_own_units(std::slice::from_ref(&self.0))
        );
    }
}

/// Our named units must be gone (only our names are checked, so parallel
/// tests cannot disturb the assert). A just-stopped transient unit may
/// linger a moment in the list, so disappearance is awaited briefly.
fn assert_no_units_named(names: &[String]) {
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut after = list_own_units(names).expect("list fixture units");
    while after.iter().any(|unit| names.contains(unit)) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(200));
        after = list_own_units(names).expect("list fixture units");
    }
    let leaked: Vec<_> = names.iter().filter(|name| after.contains(name)).collect();
    assert!(
        leaked.is_empty(),
        "units left behind: {leaked:?} (all own units: {after:?})"
    );
}

fn seed_actionable_work(data: &Path, project: &str) {
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::{InsertRecord, StorePort};
    let db = open_project_store(data, project);
    let _ = StorePort::insert(
        &db,
        "agents",
        &InsertRecord {
            id: "worker-1".into(),
            fields: [
                ("projectId".into(), JsonValue::String(project.to_string())),
                ("role".into(), JsonValue::String("worker".into())),
                ("status".into(), JsonValue::String("IDLE".into())),
            ]
            .into(),
        },
    );
    let _ = StorePort::insert(
        &db,
        "messages",
        &InsertRecord {
            id: "msg-work-1".into(),
            fields: [
                ("project_id".into(), JsonValue::String(project.to_string())),
                ("message_id".into(), JsonValue::String("msg-work-1".into())),
                ("from".into(), JsonValue::String("leader-1".into())),
                ("to".into(), JsonValue::String("worker-1".into())),
                ("delivery_state".into(), JsonValue::String("QUEUED".into())),
                (
                    "queued_at".into(),
                    JsonValue::String("2026-01-01T00:00:00.000Z".into()),
                ),
            ]
            .into(),
        },
    );
}

#[test]
fn real_iso_r3_idle_exit_with_open_work_is_orderly_and_returns() {
    if !has_user_manager() {
        eprintln!("SKIP real_iso_stayup: no systemd user manager");
        return;
    }
    // An idle exit with open work ends with status 0 (an orderly
    // record a crash could never write), the unit never restarts, no gap
    // is announced, and the runner comes back when work is queued.
    // Without the repair the exit crashes (status 1): the unit restarts,
    // a new holder appears, and the leader hears about a gap.
    let tmp = wefton_testkit::ForceTempDir::named("stayup").unwrap();
    let data = tmp.path().canonicalize().unwrap();
    let project = open_project_with_limits(
        &data,
        &format!("stayup-r3-idle-{}", std::process::id()),
        idle_limits(1),
    );
    let service = runner_unit::runner_service_name(&data, &project);
    let _log = UnitListLog::new(&service);
    let _guard = UnitGuard {
        units: vec![service.clone()],
        data_dirs: vec![data.clone()],
        home: None,
    };
    seed_leader_and_task(&data, &project);

    let start = run_wefton(
        &data,
        &[
            "runner",
            "start",
            "--project",
            &project,
            "--actor",
            "human:stayup",
            "--interval",
            "2",
        ],
    );
    assert!(
        start.status.success(),
        "runner start failed: {}",
        String::from_utf8_lossy(&start.stderr)
    );
    let (alive, pid1) = daemon_alive_and_pid(&data, &project);
    assert!(alive && pid1 > 1, "the runner must hold the project");
    eprintln!("r3-p1-1 holder pid={pid1}");

    // The idle window is one minute; the exit must come well before the
    // second window could end (a crash would restart within seconds).
    let exited = wait_pid_gone(pid1 as u32, Duration::from_secs(150));
    assert!(exited, "the runner never idled out (pid {pid1})");

    // Orderly on the record itself: only an ordered end writes this.
    let db = open_project_store(&data, &project);
    let fields = control_fields_of(&db, &project).expect("control row");
    assert_eq!(
        field_text(&fields, "holder_end").as_deref(),
        Some("orderly"),
        "idle exit must be orderly: {fields:?}"
    );
    assert_eq!(
        field_text(&fields, "wanted").as_deref(),
        Some("run"),
        "the wish survives the idle exit: {fields:?}"
    );

    // No restart: for 15 s no new holder may appear, and the unit must
    // never count a restart (a crash restarts within ~2 s).
    let watch = Instant::now() + Duration::from_secs(15);
    while Instant::now() < watch {
        let (alive, pid) = daemon_alive_and_pid(&data, &project);
        assert!(
            !alive,
            "a new runner (pid {pid}) appeared after the idle exit"
        );
        // A missing unit (unloaded after the orderly exit) is fine: only
        // a present unit may never count a restart.
        if let Some(show) = systemctl_show(&service, &["NRestarts", "MainPID"])
            && let Some(restarts) = prop_value(&show, "NRestarts")
        {
            assert_eq!(
                restarts, "0",
                "NRestarts must stay 0 after an orderly idle exit: {show:?}"
            );
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    let notices = read_leader_notices(&data, &project);
    assert!(
        notices.is_empty(),
        "no gap notice after an orderly idle exit: {notices:?}"
    );

    // The runner comes back when work is queued.
    seed_actionable_work(&data, &project);
    let resume = run_wefton(&data, &["runner", "resume", "--json"]);
    assert!(resume.status.success(), "{resume:?}");
    let (started, _, _, _) = resume_buckets(&String::from_utf8_lossy(&resume.stdout));
    assert_eq!(started, 1, "resume must start one runner");
    let deadline = Instant::now() + Duration::from_secs(60);
    let (mut alive, mut pid) = (false, 0);
    while Instant::now() < deadline {
        (alive, pid) = daemon_alive_and_pid(&data, &project);
        if alive && pid > 1 && pid != pid1 {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    assert!(
        alive && pid > 1 && pid != pid1,
        "the runner must come back for queued work (pid {pid})"
    );
    let stop = run_wefton(
        &data,
        &[
            "runner",
            "stop",
            "--project",
            &project,
            "--actor",
            "human:stayup",
        ],
    );
    assert!(stop.status.success(), "{stop:?}");
    assert_no_units_named(&[service]);
}

#[test]
#[cfg(feature = "test-runtime")]
fn real_iso_r3_stop_during_person_start_stays_stopped() {
    if !has_user_manager() {
        eprintln!("SKIP real_iso_stayup: no systemd user manager");
        return;
    }
    // `runner stop` during a person's `runner start`, six rounds.
    // The stop lands after the wish is written; it must stay stopped, and
    // the start must say so (reason=runner_stopped). Without the repair
    // the starter writes the wish again and a runner is alive afterwards.
    for round in 0..6u64 {
        let tmp = wefton_testkit::ForceTempDir::named("stayup").unwrap();
        let data = tmp.path().canonicalize().unwrap();
        let project = open_project(
            &data,
            &format!("stayup-r3-ss-{round}-{}", std::process::id()),
        );
        let service = runner_unit::runner_service_name(&data, &project);
        let _log = UnitListLog::new(&service);
        let _guard = UnitGuard {
            units: vec![service.clone()],
            data_dirs: vec![data.clone()],
            home: None,
        };
        let checkpoints = data.join("locks/testclock-retirement");
        std::fs::create_dir_all(&checkpoints).unwrap();
        let wish_lock = std::fs::File::create_new(checkpoints.join("wish")).unwrap();
        wish_lock.lock().unwrap();
        let (starter_data, starter_project) = (data.clone(), project.clone());
        let starter = std::thread::spawn(move || {
            run_wefton(
                &starter_data,
                &[
                    "runner",
                    "start",
                    "--project",
                    &starter_project,
                    "--actor",
                    "human:stayup",
                    "--interval",
                    "2",
                ],
            )
        });
        // Hold the start after it commits its wish, until stop has completed.
        let deadline = Instant::now() + Duration::from_secs(60);
        while !checkpoints.join("wish.ready").exists() {
            assert!(Instant::now() < deadline, "round {round}: no wish");
            std::thread::sleep(Duration::from_millis(50));
        }
        let stop = run_wefton(
            &data,
            &[
                "runner",
                "stop",
                "--project",
                &project,
                "--actor",
                "human:stayup",
            ],
        );
        assert!(
            stop.status.success(),
            "round {round}: stop failed: {stop:?}"
        );
        wish_lock.unlock().unwrap();
        let start = starter.join().unwrap();
        let (alive, pid) = daemon_alive_and_pid(&data, &project);
        let start_text = format!(
            "{}{}",
            String::from_utf8_lossy(&start.stdout),
            String::from_utf8_lossy(&start.stderr)
        );
        eprintln!(
            "r3-p1-2 round={round} stop_ok={} start_ok={} alive={alive} pid={pid} stop={:?} start={start_text:?}",
            stop.status.success(),
            start.status.success(),
            String::from_utf8_lossy(&stop.stdout).trim(),
        );
        assert!(
            !alive,
            "round {round}: a runner (pid {pid}) lives after the stop"
        );
        assert!(
            start_text.contains("runner_stopped"),
            "round {round}: the start must say the runner is stopped: {start_text:?}"
        );
        let _ = run_wefton(
            &data,
            &[
                "runner",
                "stop",
                "--project",
                &project,
                "--actor",
                "human:stayup",
            ],
        );
        assert_no_units_named(&[service]);
    }
}

fn field_number(
    fields: &std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
    key: &str,
) -> Option<u64> {
    match fields.get(key) {
        Some(wefton_foundation::core_error::JsonValue::Number(number)) => number.as_u64(),
        _ => None,
    }
}

#[test]
#[cfg(feature = "test-runtime")]
fn real_iso_r3_start_while_runner_ending_leaves_a_runner() {
    if !has_user_manager() {
        eprintln!("SKIP real_iso_stayup: no systemd user manager");
        return;
    }
    let tmp = wefton_testkit::ForceTempDir::named("stayup").unwrap();
    let data = tmp.path().canonicalize().unwrap();
    let project = open_project_with_limits(
        &data,
        &format!("stayup-r3-end-{}", std::process::id()),
        idle_limits(1),
    );
    let service = runner_unit::runner_service_name(&data, &project);
    let _log = UnitListLog::new(&service);
    let _guard = UnitGuard {
        units: vec![service.clone()],
        data_dirs: vec![data.clone()],
        home: None,
    };
    // The test-runtime checkpoints hold the old runner after its retirement
    // record commits and the new runner when it observes that old holder.
    let checkpoints = data.join("locks/testclock-retirement");
    std::fs::create_dir_all(&checkpoints).unwrap();
    let old_lock = std::fs::File::create_new(checkpoints.join("retiring")).unwrap();
    let new_lock = std::fs::File::create_new(checkpoints.join("retirement_wait")).unwrap();
    old_lock.lock().unwrap();
    new_lock.lock().unwrap();
    let start = run_wefton(
        &data,
        &[
            "runner",
            "start",
            "--project",
            &project,
            "--actor",
            "human:stayup",
            "--interval",
            "2",
        ],
    );
    assert!(start.status.success(), "runner start failed: {start:?}");
    let (alive, pid_old) = daemon_alive_and_pid(&data, &project);
    assert!(alive && pid_old > 1, "no old holder");
    let deadline = Instant::now() + Duration::from_secs(150);
    while !checkpoints.join("retiring.ready").exists() {
        assert!(Instant::now() < deadline, "old holder did not retire");
        std::thread::sleep(Duration::from_millis(50));
    }
    let db = open_project_store(&data, &project);
    assert!(
        control_fields_of(&db, &project)
            .is_some_and(|fields| { field_number(&fields, "retiring_pid") == Some(pid_old) }),
        "retirement checkpoint must follow the record"
    );
    let resume_data = data.clone();
    let resumer =
        std::thread::spawn(move || run_wefton(&resume_data, &["runner", "resume", "--json"]));
    let deadline = Instant::now() + Duration::from_secs(120);
    while !checkpoints.join("retirement_wait.ready").exists() {
        assert!(
            Instant::now() < deadline,
            "new holder did not wait for retirement"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    old_lock.unlock().unwrap();
    assert!(
        wait_pid_gone(pid_old as u32, Duration::from_secs(60)),
        "old holder did not exit"
    );
    new_lock.unlock().unwrap();
    let resume = resumer.join().unwrap();
    assert!(resume.status.success(), "{resume:?}");
    let (started, already, _, _) = resume_buckets(&String::from_utf8_lossy(&resume.stdout));
    assert_eq!(
        (started, already),
        (1, 0),
        "start during retirement must start a new runner"
    );
    let deadline = Instant::now() + Duration::from_secs(60);
    let (mut alive, mut pid) = (false, 0);
    while Instant::now() < deadline {
        (alive, pid) = daemon_alive_and_pid(&data, &project);
        if alive && pid > 1 && pid != pid_old {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    assert!(
        alive && pid > 1 && pid != pid_old,
        "a new runner must stand, pid {pid}"
    );
    let stop = run_wefton(
        &data,
        &[
            "runner",
            "stop",
            "--project",
            &project,
            "--actor",
            "human:stayup",
        ],
    );
    assert!(stop.status.success(), "{stop:?}");
    assert_no_units_named(&[service]);
}

#[test]
fn real_iso_r3_keep_auto_start_stop_of_slow_daemon_is_silent() {
    if !has_user_manager() {
        eprintln!("SKIP real_iso_stayup: no systemd user manager");
        return;
    }
    // `runner stop --keep-auto-start` of a slow daemon (our own,
    // frozen to stand for one that needs longer than the grace) announces
    // no gap: the ordered stop is marked on the holder itself, so the kill
    // after the grace still leaves nothing to announce. Without the repair
    // the next start announces one `runner_recovered` notice.
    let tmp = wefton_testkit::ForceTempDir::named("stayup").unwrap();
    let data = tmp.path().canonicalize().unwrap();
    let project = open_project(&data, &format!("stayup-r3-keep-{}", std::process::id()));
    let service = runner_unit::runner_service_name(&data, &project);
    let _log = UnitListLog::new(&service);
    let _guard = UnitGuard {
        units: vec![service.clone()],
        data_dirs: vec![data.clone()],
        home: None,
    };
    seed_leader_and_task(&data, &project);
    let start = run_wefton(
        &data,
        &[
            "runner",
            "start",
            "--project",
            &project,
            "--actor",
            "human:stayup",
            "--interval",
            "10",
        ],
    );
    assert!(
        start.status.success(),
        "runner start failed: {}",
        String::from_utf8_lossy(&start.stderr)
    );
    let (alive, pid) = daemon_alive_and_pid(&data, &project);
    assert!(alive && pid > 1, "the runner must hold the project");
    let pid = pid as u32;
    // Freeze an idle holder. Stopping it mid-initialization can leave
    // wefton.db.init.lock held forever, so even the stop request cannot
    // open the store. The first completed round starts a ten-second wait.
    let db = open_project_store(&data, &project);
    let deadline = Instant::now() + Duration::from_secs(10);
    while control_fields_of(&db, &project)
        .and_then(|row| field_number(&row, "holder_rounds_done"))
        .is_none_or(|rounds| rounds == 0)
    {
        assert!(
            Instant::now() < deadline,
            "daemon never finished its first round"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(db);
    let started = discovered_started(pid, "daemon");
    assert!(
        signal_verified(pid, started, &project, libc::SIGSTOP),
        "our daemon must be there to freeze"
    );

    let stop = run_wefton(
        &data,
        &[
            "runner",
            "stop",
            "--project",
            &project,
            "--actor",
            "human:stayup",
            "--keep-auto-start",
            "--json",
        ],
    );
    eprintln!(
        "r3-p1-4 stop: {} {}",
        String::from_utf8_lossy(&stop.stdout).trim(),
        String::from_utf8_lossy(&stop.stderr).trim()
    );
    assert!(
        stop.status.success(),
        "stop --keep-auto-start failed: {stop:?}"
    );
    let receipt: serde_json::Value = serde_json::from_slice(&stop.stdout).unwrap();
    assert_eq!(
        receipt["method"].as_str(),
        Some("systemd"),
        "the frozen daemon must be ended through the unit after the grace: {receipt}"
    );
    assert!(
        wait_pid_gone(pid, Duration::from_secs(30)),
        "the stopped daemon (pid {pid}) must be gone before the next start"
    );

    let resume = run_wefton(&data, &["runner", "resume", "--json"]);
    assert!(resume.status.success(), "{resume:?}");
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let (alive, pid) = daemon_alive_and_pid(&data, &project);
        if alive && pid > 1 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the next runner must hold the project"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    let db = open_project_store(&data, &project);
    let fields = control_fields_of(&db, &project).expect("control row");
    assert_eq!(
        field_text(&fields, "prev_end").as_deref(),
        Some("person"),
        "the ordered stop must be marked on the ended holder: {fields:?}"
    );
    let notices = read_leader_notices(&data, &project);
    assert!(
        notices.is_empty(),
        "no gap notice after an ordered stop: {notices:?}"
    );
    let stop = run_wefton(
        &data,
        &[
            "runner",
            "stop",
            "--project",
            &project,
            "--actor",
            "human:stayup",
        ],
    );
    assert!(stop.status.success(), "{stop:?}");
    assert_no_units_named(&[service]);
}

#[test]
fn real_iso_r3_second_starter_waits_out_first_lock() {
    if !has_user_manager() {
        eprintln!("SKIP real_iso_stayup: no systemd user manager");
        return;
    }
    // Follow-up: the wait of a second starter is as long as the first may
    // hold the lock. Another process holds the data folder's start lock for
    // 70 s (past the old 60 s wait); the start must still succeed. Without
    // the repair it fails with reason=runner_start_busy after 60 s.
    let flock = wefton_testkit::command_from("flock")
        .arg("--version")
        .output();
    assert!(
        flock.is_ok_and(|out| out.status.success()),
        "this test needs the flock(1) holder"
    );
    let tmp = wefton_testkit::ForceTempDir::named("stayup").unwrap();
    let data = tmp.path().canonicalize().unwrap();
    let project = open_project(&data, &format!("stayup-r3-lock-{}", std::process::id()));
    let service = runner_unit::runner_service_name(&data, &project);
    let _log = UnitListLog::new(&service);
    let _guard = UnitGuard {
        units: vec![service.clone()],
        data_dirs: vec![data.clone()],
        home: None,
    };
    let locks = data.join("locks");
    std::fs::create_dir_all(&locks).unwrap();
    let lock = locks.join("runner-start.lock");
    std::fs::write(&lock, b"").unwrap();

    let mut holder = wefton_testkit::command_from("flock")
        .arg(&lock)
        .arg("sleep")
        .arg("70")
        .spawn()
        .expect("spawn flock holder");
    // The start below must really queue behind the holder.
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let probe = wefton_testkit::command_from("flock")
            .arg("-n")
            .arg(&lock)
            .arg("true")
            .output()
            .expect("probe lock");
        if !probe.status.success() {
            break;
        }
        assert!(Instant::now() < deadline, "the holder never took the lock");
        std::thread::sleep(Duration::from_millis(50));
    }
    let start = run_wefton(
        &data,
        &[
            "runner",
            "start",
            "--project",
            &project,
            "--actor",
            "human:stayup",
            "--interval",
            "2",
        ],
    );
    let _ = holder.wait();
    assert!(
        start.status.success(),
        "a start behind a 70 s lock hold must succeed: {}",
        String::from_utf8_lossy(&start.stderr)
    );
    let (alive, pid) = daemon_alive_and_pid(&data, &project);
    assert!(alive && pid > 1, "the runner must hold the project");
    let stop = run_wefton(
        &data,
        &[
            "runner",
            "stop",
            "--project",
            &project,
            "--actor",
            "human:stayup",
        ],
    );
    assert!(stop.status.success(), "{stop:?}");
    assert_no_units_named(&[service]);
}

#[test]
fn real_iso_r3_detached_double_resume_starts_once() {
    if !has_user_manager() {
        eprintln!("SKIP real_iso_stayup: no systemd user manager");
        return;
    }
    // Follow-up: without a user manager "started" is said only when a
    // holder stands. Two concurrent resumes (the manager hidden by the
    // test-runtime hook, so both start detached): exactly one says
    // started, the other says already-running, and one runner holds.
    // Without the repair both say started before either child holds.
    let tmp = wefton_testkit::ForceTempDir::named("stayup").unwrap();
    let data = tmp.path().canonicalize().unwrap();
    let empty_runtime = tmp.path().join("noruntime");
    std::fs::create_dir_all(&empty_runtime).unwrap();
    let empty_runtime = empty_runtime.to_str().unwrap().to_string();
    let project = open_project(&data, &format!("stayup-r3-det-{}", std::process::id()));
    let service = runner_unit::runner_service_name(&data, &project);
    let _log = UnitListLog::new(&service);
    let _guard = UnitGuard {
        units: vec![service.clone()],
        data_dirs: vec![data.clone()],
        home: None,
    };
    let fire = |data: PathBuf, runtime: String, at_ms: u64| {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(at_ms));
            run_wefton_with_envs(
                &data,
                &["runner", "resume", "--json"],
                &[("WEFTON_TEST_XDG_RUNTIME_DIR", runtime.as_str())],
            )
        })
    };
    let first = fire(data.clone(), empty_runtime.clone(), 0);
    let second = fire(data.clone(), empty_runtime.clone(), 50);
    let a = first.join().unwrap();
    let b = second.join().unwrap();
    assert!(a.status.success(), "{a:?}");
    assert!(b.status.success(), "{b:?}");
    let a_text = String::from_utf8_lossy(&a.stdout).trim().to_string();
    let b_text = String::from_utf8_lossy(&b.stdout).trim().to_string();
    eprintln!("r3-f2 a={a_text} b={b_text}");
    let (a_s, a_r, a_k, a_f) = resume_buckets(&a_text);
    let (b_s, b_r, b_k, b_f) = resume_buckets(&b_text);
    assert!(
        (a_s == 1 && b_r == 1) || (b_s == 1 && a_r == 1),
        "exactly one resume must say started: a={a_text} b={b_text}"
    );
    assert_eq!(a_k + b_k + a_f + b_f, 0, "nothing skipped or failed");
    let deadline = Instant::now() + Duration::from_secs(60);
    let (mut alive, mut pid) = (false, 0);
    while Instant::now() < deadline {
        (alive, pid) = daemon_alive_and_pid(&data, &project);
        if alive && pid > 1 {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(alive && pid > 1, "one runner must hold the project");
    // Under load the detached daemon can outlast one stop escalation;
    // it always dies (SIGKILL lands once scheduled), so insist briefly.
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let stop = run_wefton(
            &data,
            &[
                "runner",
                "stop",
                "--project",
                &project,
                "--actor",
                "human:stayup",
            ],
        );
        if stop.status.success() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the detached runner never stopped: {stop:?}"
        );
        std::thread::sleep(Duration::from_secs(2));
    }
    assert_no_units_named(&[service]);
}

#[test]
fn real_iso_r3_auto_start_during_pending_restart_keeps_crash_count() {
    if !has_user_manager() {
        eprintln!("SKIP real_iso_stayup: no systemd user manager");
        return;
    }
    // Follow-up: a pending auto-restart is not reset. After three crashes
    // (so the next backoff is seconds wide) the daemon is killed once more
    // and `resume` arrives during the pending restart: the restarted runner
    // holds (already-running), and NRestarts still counts every crash.
    // Without the repair the start resets the count to 0 and starts fresh.
    let tmp = wefton_testkit::ForceTempDir::named("stayup").unwrap();
    let data = tmp.path().canonicalize().unwrap();
    let project = open_project(&data, &format!("stayup-r3-pend-{}", std::process::id()));
    let service = runner_unit::runner_service_name(&data, &project);
    let _log = UnitListLog::new(&service);
    let _guard = UnitGuard {
        units: vec![service.clone()],
        data_dirs: vec![data.clone()],
        home: None,
    };
    let start = run_wefton(
        &data,
        &[
            "runner",
            "start",
            "--project",
            &project,
            "--actor",
            "human:stayup",
            "--interval",
            "2",
        ],
    );
    assert!(
        start.status.success(),
        "runner start failed: {}",
        String::from_utf8_lossy(&start.stderr)
    );
    let wait_holder = |data: &Path, project: &str, not: u64| -> u64 {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let (alive, pid) = daemon_alive_and_pid(data, project);
            if alive && pid > 1 && pid != not {
                return pid;
            }
            assert!(Instant::now() < deadline, "no new holder after a crash");
            std::thread::sleep(Duration::from_millis(150));
        }
    };
    let mut pid = wait_holder(&data, &project, 0);
    for crash in 1..=3u64 {
        verified_kill_sigkill(
            pid as u32,
            discovered_started(pid as u32, "holder"),
            &project,
        );
        pid = wait_holder(&data, &project, pid);
        eprintln!("r3-f3 crash {crash} recovered pid={pid}");
    }
    verified_kill_sigkill(
        pid as u32,
        discovered_started(pid as u32, "holder"),
        &project,
    );
    // The restart is pending once the unit reports no main process with a
    // restart on its way; firing on MainPID alone could land before the
    // manager schedules the restart (a failed look at that instant is a
    // fresh start, correctly).
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let pending = systemctl_show(&service, &["MainPID", "SubState"]).is_some_and(|show| {
            prop_value(&show, "MainPID") == Some("0")
                && prop_value(&show, "SubState") == Some("auto-restart")
        });
        if pending {
            break;
        }
        assert!(Instant::now() < deadline, "no pending restart seen");
        std::thread::sleep(Duration::from_millis(10));
    }
    let resume = run_wefton(&data, &["runner", "resume", "--json"]);
    assert!(resume.status.success(), "{resume:?}");
    let text = String::from_utf8_lossy(&resume.stdout).trim().to_string();
    eprintln!("r3-f3 resume: {text}");
    let (started, already, _, _) = resume_buckets(&text);
    assert_eq!(
        (started, already),
        (0, 1),
        "the pending restart holds; nothing new is started: {text}"
    );
    let show = systemctl_show(&service, &["NRestarts", "MainPID"]).expect("unit show");
    let restarts: u32 = prop_value(&show, "NRestarts")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    assert!(
        restarts >= 3,
        "NRestarts must still count every crash (got {restarts}): {show:?}"
    );
    let (alive, _) = daemon_alive_and_pid(&data, &project);
    assert!(alive, "the restarted runner must hold the project");
    let stop = run_wefton(
        &data,
        &[
            "runner",
            "stop",
            "--project",
            &project,
            "--actor",
            "human:stayup",
        ],
    );
    assert!(stop.status.success(), "{stop:?}");
    assert_no_units_named(&[service]);
}

#[cfg(feature = "test-runtime")]
#[test]
fn real_iso_login_resume_uses_the_managers_unit_path_across_shells() {
    use std::io::Read;
    use std::os::unix::fs::PermissionsExt;
    // Keep the Unix socket name short even with a long test TMPDIR.
    let tmp = tempfile::Builder::new()
        .prefix("wf-login-")
        .tempdir_in("/tmp")
        .unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let home = root.join("home");
    let data = root.join("data");
    let shell = root.join("shell config");
    for dir in [&home, &data, &shell] {
        std::fs::create_dir(dir).unwrap();
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    std::fs::write(
        data.join(".wefton-made"),
        format!("wefton-data 1\n{}\n", data.display()),
    )
    .unwrap();
    let _socket = std::os::unix::net::UnixListener::bind(root.join("bus")).unwrap();
    let ctl = root.join("ctl");
    std::fs::write(
        &ctl,
        r#"#!/bin/sh
dir=${0%/*}
case "$*" in
  "--user show --property=UnitPath --value") cat "$dir/paths";;
  "--user daemon-reload") echo reload >> "$dir/reloads"; test ! -f "$dir/refuse";;
  *) exit 1;;
esac
"#,
    )
    .unwrap();
    std::fs::set_permissions(&ctl, std::fs::Permissions::from_mode(0o700)).unwrap();
    let command = |config: &Path, args: &[&str]| {
        wefton_testkit::command_from(wefton_bin())
            .args(args)
            .arg("--data-dir")
            .arg(&data)
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", config)
            .env("XDG_DATA_HOME", root.join("shell $data%"))
            .env("CODEX_HOME", root.join("shell codex"))
            .env_remove("XDG_CACHE_HOME")
            .env("UNRELATED_FOLDER", "excluded-from-unit")
            .env_remove("XDG_STATE_HOME")
            .env("WEFTON_TEST_XDG_RUNTIME_DIR", &root)
            .env("WEFTON_TEST_SYSTEMD_RUN", "/bin/true")
            .env("WEFTON_TEST_SYSTEMCTL", &ctl)
            .env("WEFTON_RUNNER_AUTO_START", "0")
            .output()
            .unwrap()
    };
    let set = |config: &Path, value| {
        command(
            config,
            &[
                "settings",
                "set",
                "runner.start_at_login",
                value,
                "--actor",
                "human:stayup",
            ],
        )
    };
    let default = home.join(".config");
    let units = default.join("systemd/user");
    let name = runner_unit::resume_unit_name(&data);
    let unit = units.join(&name);
    let link = units.join("default.target.wants").join(&name);
    std::fs::write(
        root.join("paths"),
        format!("{} /etc/systemd/user\n", units.display()),
    )
    .unwrap();
    let on = set(&shell, "true");
    assert!(on.status.success(), "{on:?}");
    assert!(unit.is_file(), "shell-only directory cannot start a runner");
    let mut body = String::new();
    std::fs::File::open(&unit)
        .unwrap()
        .take(65537)
        .read_to_string(&mut body)
        .unwrap();
    assert!(body.contains(&format!(
        "Environment=\"XDG_CONFIG_HOME={}\"\n",
        shell.display()
    )));
    assert!(body.contains(&format!(
        "Environment=\"XDG_DATA_HOME={}/shell $data%%\"\n",
        root.display()
    )));
    assert!(body.contains("UnsetEnvironment=XDG_STATE_HOME\n"));
    assert!(body.contains("UnsetEnvironment=XDG_CACHE_HOME\n"));
    assert!(body.contains(&format!(
        "Environment=\"CODEX_HOME={}/shell codex\"\n",
        root.display()
    )));
    assert!(!body.contains("excluded-from-unit"));
    assert_eq!(std::fs::read_link(&link).unwrap(), unit);
    assert!(!shell.join("systemd").exists());
    assert_eq!(
        std::fs::read_to_string(root.join("reloads")).unwrap(),
        "reload\n"
    );
    let plan = command(&default, &["uninstall", "--json"]);
    assert!(plan.status.success(), "{plan:?}");
    let plan: serde_json::Value = serde_json::from_slice(&plan.stdout).unwrap();
    for kind in ["resume_unit", "resume_unit_link"] {
        assert!(
            plan["remove"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["kind"] == kind),
            "{plan}"
        );
    }
    let off = set(&default, "false");
    assert!(off.status.success(), "{off:?}");
    assert!(!unit.exists() && !link.is_symlink());
    assert_eq!(
        std::fs::read_to_string(root.join("reloads")).unwrap(),
        "reload\nreload\n"
    );

    // A custom configuration used by the manager itself is valid as well.
    let custom = shell.join("systemd/user");
    std::fs::write(
        root.join("paths"),
        format!("{} /etc/systemd/user\n", custom.display()),
    )
    .unwrap();
    std::fs::write(root.join("refuse"), "").unwrap();
    let failed = set(&shell, "true");
    assert!(!failed.status.success(), "reload failed: {failed:?}");
    std::fs::remove_file(root.join("refuse")).unwrap();
    assert!(set(&shell, "true").status.success());
    assert!(custom.join(&name).is_file());
    std::fs::write(root.join("refuse"), "").unwrap();
    assert!(!set(&shell, "false").status.success());
    assert!(!custom.join(&name).exists());
    std::fs::remove_file(root.join("refuse")).unwrap();
    assert!(set(&shell, "false").status.success());
    assert_eq!(
        std::fs::read_to_string(root.join("reloads"))
            .unwrap()
            .lines()
            .count(),
        6
    );

    // Never use a prefix match, guess a third directory, or claim success.
    std::fs::write(
        root.join("paths"),
        format!("{}.control /etc/systemd/user\n", units.display()),
    )
    .unwrap();
    let refused = set(&shell, "true");
    assert!(!refused.status.success(), "{refused:?}");
    assert!(!unit.exists() && !custom.join(&name).exists());
    assert!(!runner_unit::start_at_login_enabled(&data));
    assert!(command(&shell, &["uninstall", "--json"]).status.success());
}

/// Model different manager defaults on this unit alone. Never change the
/// shared user manager. ExecStartPost sees the same unit environment as
/// the daemon and reports just the four folder choices to the test.
#[cfg(feature = "test-runtime")]
#[test]
fn real_iso_runner_unit_keeps_shell_xdg_choices_including_defaults() {
    use std::io::Read;
    use std::os::unix::fs::PermissionsExt;

    for explicit in [true, false] {
        let tmp = wefton_testkit::ForceTempDir::named("stayup-xdg").unwrap();
        let data = tmp.path().canonicalize().unwrap();
        let home = data.join("home");
        std::fs::create_dir(&home).unwrap();
        let project = open_project(&data, &format!("xdg-{}-{explicit}", std::process::id()));
        let _guard = UnitGuard {
            units: vec![runner_unit::runner_service_name(&data, &project)],
            data_dirs: vec![data.clone()],
            home: None,
        };
        seed_leader_and_task(&data, &project);
        let script = |name: &str, body: &str| {
            let path = data.join(name);
            std::fs::write(&path, body).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
            path
        };
        script(
            "folders",
            r#"#!/bin/sh
dir=${0%/*}
printf '%s\n' "${XDG_CONFIG_HOME:-$HOME/.config}" "${XDG_DATA_HOME:-$HOME/.local/share}" "${XDG_STATE_HOME:-$HOME/.local/state}" "${XDG_CACHE_HOME:-$HOME/.cache}" > "$dir/seen.tmp"
mv "$dir/seen.tmp" "$dir/seen"
"#,
        );
        let run = script(
            "manager",
            r#"#!/bin/sh
dir=${0%/*}
for name in XDG_CONFIG_HOME XDG_DATA_HOME XDG_STATE_HOME XDG_CACHE_HOME; do
    case " $* " in
        *" --setenv=$name "*|*" --setenv=$name="*) ;;
        *) set -- "--setenv=$name=$dir/manager-$name" "$@" ;;
    esac
done
exec /usr/bin/systemd-run "--property=ExecStartPost=$dir/folders" "$@"
"#,
        );
        let mut command = wefton_testkit::command_from(wefton_bin());
        command
            .args([
                "runner",
                "start",
                "--project",
                &project,
                "--actor",
                "human:stayup",
                "--data-dir",
            ])
            .arg(&data)
            .env("HOME", &home)
            .env("WEFTON_RUNNER_AUTO_START", "0")
            .env("WEFTON_TEST_SYSTEMD_RUN", run);
        let mut expected = String::new();
        for (name, default) in [
            ("XDG_CONFIG_HOME", ".config"),
            ("XDG_DATA_HOME", ".local/share"),
            ("XDG_STATE_HOME", ".local/state"),
            ("XDG_CACHE_HOME", ".cache"),
        ] {
            let path = if explicit {
                let path = data.join(format!("shell {name}"));
                command.env(name, &path);
                path
            } else {
                command.env_remove(name);
                home.join(default)
            };
            expected.push_str(&format!("{}\n", path.display()));
        }
        let out = crate::harness::ext::run_command_timeout(&mut command, Duration::from_secs(60))
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let mut seen = String::new();
        std::fs::File::open(data.join("seen"))
            .unwrap()
            .take(16384)
            .read_to_string(&mut seen)
            .unwrap();
        assert_eq!(seen, expected, "runner start with explicit={explicit}");
    }
}

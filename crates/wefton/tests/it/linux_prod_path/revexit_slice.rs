//! A run through the installed program (runner start, one turn, runner
//! stop) keeps the run slice with its quota and weight while the data
//! folder exists; a crash leftover goes at the next runner start.
use super::{AGENT, PROJECT, seed};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use wefton_isolation_backends::bwrap_launch::{
    Scope, ScopeLimits, pool_slice_name, release_removed_pool_slice,
};

fn runtime_dir() -> String {
    format!("/run/user/{}", users_uid())
}

#[allow(unsafe_code)]
fn users_uid() -> u32 {
    // SAFETY: geteuid only reads the process credential.
    unsafe { libc::geteuid() }
}

fn systemctl_show(slice: &str, property: &str) -> Option<String> {
    let output = Command::new("/usr/bin/systemctl")
        .args(["--user", "show", slice, &format!("--property={property}")])
        .env("XDG_RUNTIME_DIR", runtime_dir())
        .env_remove("DBUS_SESSION_BUS_ADDRESS")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout)
        .ok()?
        .strip_prefix(&format!("{property}="))?
        .split_whitespace()
        .next()
        .map(str::to_owned)
}

fn slice_is_active(slice: &str) -> bool {
    systemctl_show(slice, "ActiveState").as_deref() == Some("active")
}

/// Gone for every purpose: not active, no drop-in left,
/// no drop-in files under the runtime dir.
fn slice_is_gone(slice: &str) -> bool {
    if slice_is_active(slice) {
        return false;
    }
    if systemctl_show(slice, "DropInPaths").is_some_and(|paths| !paths.trim().is_empty()) {
        return false;
    }
    let conf_dir = Path::new(&runtime_dir())
        .join("systemd/user.control")
        .join(format!("{slice}.d"));
    match std::fs::read_dir(&conf_dir) {
        Ok(entries) => entries
            .flatten()
            .all(|entry| !entry.path().extension().is_some_and(|ext| ext == "conf")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
        Err(_) => false,
    }
}

fn run_wefton(root: &Path, args: &[&str]) -> std::process::Output {
    wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args(args)
        .arg("--data-dir")
        .arg(root)
        .env("WEFTON_RUNNER_AUTO_START", "0")
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", root)
        .current_dir(root)
        .output()
        .unwrap()
}

/// Stops the runner even when the test fails midway.
struct StopGuard {
    root: PathBuf,
}

impl Drop for StopGuard {
    fn drop(&mut self) {
        run_wefton(
            &self.root,
            &[
                "runner",
                "stop",
                "--project",
                PROJECT,
                "--actor",
                "human:test",
            ],
        );
    }
}

#[test]
fn real_iso_runner_stop_keeps_pool_slice_after_a_turn() {
    if !Path::new("/usr/bin/systemctl").is_file() || !Path::new("/usr/bin/bwrap").is_file() {
        eprintln!("SKIPPED: no systemd user manager or bubblewrap");
        return;
    }
    let data = tempfile::tempdir().unwrap();
    let root = data.path().canonicalize().unwrap();
    let workspace = root.join("repo");
    std::fs::create_dir(&workspace).unwrap();
    let bwrap = std::fs::canonicalize("/usr/bin/bwrap").unwrap();
    seed(&root, &workspace, &bwrap, true);
    // The sweep tests' mutual exclusion (see the seat sweep test): the
    // planted leftover is global sweep bait until the runner start below
    // takes it, so no other sweeping test may run inside this window.
    let claim = wefton_testkit::shared_by_this_user("wefton-test-sweep-claim");
    let _sweep = wefton_host_state::run_locks::take_exclusive_waiting(
        &claim,
        "sweep-test",
        Duration::from_secs(120),
    )
    .expect("the sweep test lock");
    // A crash leftover from another installation: a slice whose data
    // folder is gone without any release.
    let crashed = root.join("crashed-data");
    std::fs::create_dir(&crashed).unwrap();
    let pool = wefton_isolation_rules::space_budget::cpu_quota_basis_points(
        wefton_isolation_rules::space_budget::cpu_machine_pool_cores(
            wefton_isolation_rules::space_budget::HostCaps::linux().logical_cpus,
        ),
    );
    let crashed_limits = ScopeLimits::from_policy("256m", 1024, 1.0)
        .unwrap()
        .with_pool_share(None, 25)
        .with_run_slice(crashed.clone(), pool, true);
    if Scope::detect(crashed_limits, Duration::from_secs(10)).is_err() {
        eprintln!("SKIPPED: shared user scope unavailable");
        return;
    }
    let leftover = pool_slice_name(&crashed);
    assert!(slice_is_active(&leftover));
    std::fs::remove_dir_all(&crashed).unwrap();
    let _stop = StopGuard { root: root.clone() };
    // Runner start: the crash leftover goes with the sweep.
    let start = run_wefton(
        &root,
        &[
            "runner",
            "start",
            "--project",
            PROJECT,
            "--actor",
            "human:test",
            "--paused",
        ],
    );
    assert!(
        start.status.success(),
        "runner start: {}",
        String::from_utf8_lossy(&start.stderr)
    );
    assert!(
        slice_is_gone(&leftover),
        "the crash leftover goes at the next start"
    );
    drop(_sweep);
    // One turn through the installed program, in the background: the
    // test watches the slice go active while the turn runs. Same command
    // as `run_agent`.
    let slice = pool_slice_name(&root);
    let turn = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args([
            "session",
            "run",
            "--once",
            "--write",
            "--project",
            PROJECT,
            "--agent",
            AGENT,
            "--actor",
            "human:test",
            "--data-dir",
        ])
        .arg(&root)
        .args(["--run-id", "slice-run"])
        .env("PATH", "/usr/bin:/bin")
        .env("WEFTON_RUNNER_AUTO_START", "0")
        .env("HOME", &root)
        .current_dir(&root)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    // The 100 ms poll below races the orphan reaper's age gate: the note
    // keeps the reaper from collecting the exited turn first.
    let _noted = wefton_testkit::testproc::NotedSpawn::note(&turn);
    let turn_pid = turn.id();
    assert!(turn_pid > 1, "the test only ends what it started itself");
    let mut seen_active = false;
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    let mut waited: Option<std::process::Output> = None;
    let mut turn = Some(turn);
    while std::time::Instant::now() < deadline {
        if slice_is_active(&slice) {
            seen_active = true;
        }
        match turn.as_mut().unwrap().try_wait().unwrap() {
            Some(_) => {
                waited = Some(turn.take().unwrap().wait_with_output().unwrap());
                break;
            }
            None => std::thread::sleep(Duration::from_millis(100)),
        }
    }
    if let Some(mut turn) = turn {
        turn.kill().unwrap();
        let _ = turn.wait();
        panic!("the turn did not end within 60s");
    }
    let turn = waited.unwrap();
    assert!(
        turn.status.success(),
        "one turn: status={} stdout={} stderr={}",
        turn.status,
        String::from_utf8_lossy(&turn.stdout),
        String::from_utf8_lossy(&turn.stderr)
    );
    assert!(
        seen_active,
        "the turn really made the run slice while it ran"
    );
    // Runner stop: the slice stays with its quota and weight, because
    // the data folder exists. Only uninstall (after the folder is gone)
    // and the sweep of crash leftovers take slices.
    let stop = run_wefton(
        &root,
        &[
            "runner",
            "stop",
            "--project",
            PROJECT,
            "--actor",
            "human:test",
        ],
    );
    assert!(
        stop.status.success(),
        "runner stop: {}",
        String::from_utf8_lossy(&stop.stderr)
    );
    assert!(
        slice_is_active(&slice),
        "runner stop keeps the run slice while the data folder exists"
    );
    let quota = systemctl_show(&slice, "CPUQuotaPerSecUSec").unwrap_or_default();
    let weight = systemctl_show(&slice, "CPUWeight").unwrap_or_default();
    assert!(
        !quota.is_empty() && quota != "infinity" && !weight.is_empty() && weight != "[not set]",
        "the kept slice keeps its quota and weight: quota={quota:?} weight={weight:?}"
    );
    // Cleanup like uninstall: the runner is stopped, so the folder goes
    // first, then its slice, leaving no unit behind for the census.
    drop(_stop);
    drop(data);
    release_removed_pool_slice(&slice);
}

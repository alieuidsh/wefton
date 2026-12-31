//! A full disk locks nobody out. Every test below runs the
//! installed command (`CARGO_BIN_EXE_wefton`); the full-disk ones run inside a
//! small tmpfs in a user namespace (via `bwrap`, never a real disk).
//! bwrap itself makes the small disk before each such test runs; the tests
//! mount and bind nothing themselves. Tests whose subject needs a real bwrap
//! skip loud where the host has none
//! (`WEFTON_REQUIRE_REAL_BWRAP=1` requires it instead).
//! The rest run everywhere.

#![cfg(target_os = "linux")]

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

fn wefton_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_wefton"))
}

fn run_cli(home: &Path, cwd: &Path, args: &[&str]) -> Output {
    let mut cmd = wefton_testkit::wefton_command_from(wefton_bin());
    cmd.env_clear();
    wefton_testkit::test_lang::pin_child_lang_after_clear(&mut cmd);
    cmd.args(args)
        .current_dir(cwd)
        .env("HOME", home)
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .env("WEFTON_LANG", "en")
        .env("WEFTON_RUNNER_AUTO_START", "0")
        .output()
        .expect("spawn wefton")
}

fn stdout_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// True when this host has a real bwrap; otherwise a loud skip, unless the
/// REAL-BWRAP job requires it. Same shape as
/// `sandbox_limits_cgroup::real_scoped_bwrap_or_skip`.
fn require_bwrap_or_skip(test: &str) -> bool {
    if std::path::Path::new("/usr/bin/bwrap").is_file() {
        return true;
    }
    if std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_some_and(|v| v == "1") {
        panic!("WEFTON_REQUIRE_REAL_BWRAP=1 but /usr/bin/bwrap is missing: {test} needs it");
    }
    eprintln!("SKIP diskfull_cures {test}: /usr/bin/bwrap is missing on this host");
    false
}

fn init_git_repo(repo: &Path) {
    std::fs::create_dir_all(repo).unwrap();
    let run_git = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(args)
            .output()
            .expect("run git");
        assert!(out.status.success(), "git {args:?} failed: {out:?}");
    };
    run_git(&["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("a.txt"), "hello\n").unwrap();
    run_git(&["add", "-A"]);
    run_git(&[
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@e.invalid",
        "commit",
        "-qm",
        "init",
    ]);
}

#[path = "support/sandbox_test_support.rs"]
mod sandbox_test_support;

/// Stage a data dir with no `setup`: fake container shims plus a real
/// `sandbox init` (re-execed below), then the approved roots written
/// directly — the same shape `n01_project_limits_cli` uses. Full setup
/// needs a real bwrap on the host and fails where none exists; nothing
/// below needs more than this stage.
fn setup_data_dir(home: &Path, data: &Path, repo: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(home).unwrap();
    std::fs::create_dir_all(data).unwrap();
    std::fs::set_permissions(data, std::fs::Permissions::from_mode(0o700)).unwrap();
    let root = data.parent().unwrap();
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    for name in ["podman", "bwrap"] {
        wefton_testkit::exec_fixture::write_executable(
            &bin.join(name),
            b"#!/bin/sh\nexit 0\n",
            0o755,
        )
        .unwrap();
    }
    let exe = std::env::current_exe().unwrap();
    let init = wefton_testkit::command_from(&exe)
        .current_dir(repo)
        .env("PATH", format!("{}:/usr/bin:/bin", bin.to_str().unwrap()))
        .args([
            "--exact",
            "diskfull_cures::sandbox_test_support::run",
            "--nocapture",
        ])
        .env("WEFTON_TEST_SANDBOX_ACTOR", "human:test")
        .env("WEFTON_TEST_SANDBOX_DATA", data)
        .output()
        .expect("sandbox init");
    assert!(
        init.status.success(),
        "sandbox init failed: {}",
        String::from_utf8_lossy(&init.stderr)
    );
    let roots = data.join("sandbox/approved-roots.json");
    std::fs::write(
        &roots,
        serde_json::json!({"write": [root.to_str().unwrap()]}).to_string(),
    )
    .unwrap();
    std::fs::set_permissions(&roots, std::fs::Permissions::from_mode(0o600)).unwrap();
}

fn open_pfull(home: &Path, data: &Path, repo: &Path) -> String {
    let data_s = data.to_str().unwrap();
    let repo_s = repo.to_str().unwrap();
    let open = run_cli(
        home,
        repo,
        &[
            "project",
            "open",
            "--name",
            "pfull",
            "--repo",
            repo_s,
            "--actor",
            "human:test",
            "--data-dir",
            data_s,
        ],
    );
    assert!(
        open.status.success(),
        "project open failed: stdout={} stderr={}",
        stdout_of(&open),
        stderr_of(&open)
    );
    let val: serde_json::Value = serde_json::from_slice(&open.stdout).unwrap();
    val["id"].as_str().unwrap().to_owned()
}

fn setup_data_dir_and_project(home: &Path, data: &Path, repo: &Path) -> String {
    setup_data_dir(home, data, repo);
    open_pfull(home, data, repo)
}

/// Run this test's body on a fresh tmpfs of `size_bytes`: outside, re-exec
/// this exact test under `bwrap`; inside (`DISKFULL_TMPFS` set), run `body`
/// with the mount. Asserts the inner run really ran one test. `stage` (a
/// host path, visible inside through the whole-root bind) travels in
/// `DISKFULL_STAGE` for the body to copy from.
fn on_tmpfs(test_name: &str, size_bytes: u64, stage: &Path, body: impl FnOnce(&Path)) {
    const MARKER: &str = "DISKFULL_TMPFS";
    if let Some(mount) = std::env::var_os(MARKER) {
        body(Path::new(&mount));
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mount = dir.path().join("disk");
    std::fs::create_dir(&mount).unwrap();
    let exe = std::env::current_exe().unwrap();
    // Map the user to root inside so files the test makes are owned by the
    // same user the product sees. (Host roots still appear as nobody, which
    // is why setup runs outside: the product rightly refuses them.)
    let output = Command::new("/usr/bin/bwrap")
        .args(["--uid", "0", "--gid", "0"])
        .args(["--dev-bind", "/", "/"])
        .args(["--size", &size_bytes.to_string()])
        .arg("--tmpfs")
        .arg(&mount)
        .arg("--")
        .arg(exe.to_str().unwrap())
        .args(["--exact", test_name, "--nocapture"])
        .env(MARKER, &mount)
        .env("DISKFULL_STAGE", stage)
        .env("CARGO_BIN_EXE_wefton", wefton_bin())
        .output()
        .expect("bwrap tmpfs");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "tmpfs test {test_name} failed: {}\n{stdout}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr),
    );
}

/// The `--if-due --json` outcome object: host retention appends its own JSON
/// line after the schedule one, so read per line.
fn if_due_outcome(stdout: &[u8]) -> serde_json::Value {
    String::from_utf8_lossy(stdout)
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .find(|value: &serde_json::Value| value.get("outcome").is_some())
        .expect("an outcome line in --if-due --json output")
}

fn free_bytes(path: &Path) -> u64 {
    let out = Command::new("stat")
        .args(["-f", "-c", "%a %S"])
        .arg(path)
        .output()
        .expect("stat -f");
    let text = String::from_utf8_lossy(&out.stdout);
    let mut parts = text.split_whitespace();
    let blocks: u64 = parts.next().unwrap_or("0").parse().unwrap_or(0);
    let size: u64 = parts.next().unwrap_or("0").parse().unwrap_or(0);
    blocks.saturating_mul(size)
}

/// Fill `dir` (on the tmpfs) until `target_free` bytes are left, with files
/// the product never touches. Returns the filler dir for later removal.
/// Resumes numbering so a second call fills further.
fn fill_to(dir: &Path, target_free: u64) -> PathBuf {
    let filler = dir.join("filler-outside-data");
    std::fs::create_dir_all(&filler).unwrap();
    let bytes = free_bytes(dir).checked_sub(target_free).unwrap();
    assert!(bytes <= 32 << 20);
    if bytes != 0 {
        let file =
            std::fs::File::create_new(filler.join(format!("fill-{target_free}-{bytes}"))).unwrap();
        rustix::fs::fallocate(&file, rustix::fs::FallocateFlags::empty(), 0, bytes).unwrap();
    }
    assert_eq!(free_bytes(dir), target_free);
    filler
}

/// P1 Full disk: with 0 bytes free on the data folder's disk, every
/// read-only command, space-reclaiming `maintenance`, and `backup create`
/// to another disk work; the reserve is given up and made again.
/// Phase A (48 KiB free) is the audit's `project limits set` case: the
/// change commits and the command says so.
#[test]
fn real_iso_diskfull_zero_bytes_reads_maintenance_and_offdisk_backup_work() {
    if !require_bwrap_or_skip(
        "real_iso_diskfull_zero_bytes_reads_maintenance_and_offdisk_backup_work",
    ) {
        return;
    }
    // Outside the user namespace: stage the data dir (sandbox init cannot
    // run inside: host roots appear as nobody there and the product
    // rightly refuses them). The inside half copies it onto the tmpfs.
    if std::env::var_os("DISKFULL_TMPFS").is_none() {
        let stage = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(stage.path()).unwrap();
        let s_home = root.join("home");
        let s_data = root.join("data");
        let s_repo = root.join("repo");
        init_git_repo(&s_repo);
        setup_data_dir(&s_home, &s_data, &s_repo);
        on_tmpfs(
            "diskfull_cures::real_iso_diskfull_zero_bytes_reads_maintenance_and_offdisk_backup_work",
            16 * 1024 * 1024,
            &root,
            zero_bytes_body,
        );
        return;
    }
    on_tmpfs(
        "diskfull_cures::real_iso_diskfull_zero_bytes_reads_maintenance_and_offdisk_backup_work",
        16 * 1024 * 1024,
        Path::new(""),
        zero_bytes_body,
    );
}

fn zero_bytes_body(mount: &Path) {
    let stage = PathBuf::from(std::env::var_os("DISKFULL_STAGE").expect("staged setup"));
    let mount = std::fs::canonicalize(mount).unwrap();
    let home = mount.join("home");
    let data = mount.join("data");
    let repo = mount.join("repo");
    std::fs::create_dir_all(&home).unwrap();
    let bin = mount.join("bin");
    for (from, to) in [("data", &data), ("repo", &repo), ("bin", &bin)] {
        let cp = Command::new("cp")
            .args(["-a"])
            .arg(stage.join(from))
            .arg(to)
            .output()
            .expect("copy the staged dir");
        assert!(cp.status.success(), "copy {} failed", from);
    }
    // The staged init names staging paths; point them at the mount.
    let from = stage.to_str().unwrap().to_owned();
    let to = mount.to_str().unwrap().to_owned();
    for rel in [
        "sandbox/approved-roots.json",
        "sandbox.json",
        "sandbox/authority.json",
        "sandbox/git-metadata.json",
    ] {
        let path = data.join(rel);
        if let Ok(text) = std::fs::read_to_string(&path) {
            std::fs::write(&path, text.replace(&from, &to)).unwrap();
        }
    }
    let roots = std::fs::read_to_string(data.join("sandbox/approved-roots.json")).unwrap();
    assert!(
        roots.contains(&to),
        "approved roots must name the mount: {roots}"
    );
    let project_id = open_pfull(&home, &data, &repo);
    {
        let data_s = data.to_str().unwrap();
        let reserve = data.join(".disk-reserve");
        assert!(reserve.is_file(), "open makes the disk reserve");

        // Phase A: 48 KiB free. The change commits AND the command
        // succeeds (before: rc=1 after committing).
        let filler = fill_to(&mount, 48 * 1024);
        let set = run_cli(
            &home,
            &repo,
            &[
                "project",
                "limits",
                "set",
                "heartbeat_s=49",
                "--project",
                &project_id,
                "--actor",
                "human:test",
                "--data-dir",
                data_s,
            ],
        );
        assert!(
            set.status.success(),
            "limits set at 48 KiB free failed: stdout={} stderr={}",
            stdout_of(&set),
            stderr_of(&set)
        );
        let audit = std::fs::read_to_string(data.join("audit.log")).unwrap();
        assert!(
            audit.contains("policy.limits_set"),
            "limits event missing from audit.log"
        );

        // Room again: the next command remakes the reserve Phase A spent.
        std::fs::remove_dir_all(&filler).unwrap();
        let status = run_cli(&home, &repo, &["status", "--data-dir", data_s]);
        assert!(status.status.success());
        assert!(reserve.is_file(), "the reserve is remade when roomy");

        // Phase B: 0 bytes free. Reads, reclaiming maintenance and an
        // off-disk backup all work.
        let filler = fill_to(&mount, 0);
        assert!(
            free_bytes(&mount) < 1024,
            "disk must read (near-)0 bytes free, has {}",
            free_bytes(&mount)
        );
        for args in [
            vec!["status", "--data-dir", data_s],
            vec![
                "task",
                "list",
                "--project",
                &project_id,
                "--actor",
                "human:test",
                "--data-dir",
                data_s,
            ],
            vec![
                "settings",
                "show",
                "--project",
                &project_id,
                "--data-dir",
                data_s,
            ],
            vec![
                "project",
                "limits",
                "show",
                "--project",
                &project_id,
                "--data-dir",
                data_s,
            ],
        ] {
            let out = run_cli(&home, &repo, &args);
            assert!(
                out.status.success(),
                "{} at 0 bytes failed: stdout={} stderr={}",
                args.join(" "),
                stdout_of(&out),
                stderr_of(&out)
            );
        }
        for step in ["prune", "worktrees"] {
            let out = run_cli(
                &home,
                &repo,
                &[
                    "maintenance",
                    "--only",
                    step,
                    "--project",
                    &project_id,
                    "--actor",
                    "human:test",
                    "--data-dir",
                    data_s,
                ],
            );
            assert!(
                out.status.success(),
                "maintenance --only {step} at 0 bytes failed: stdout={} stderr={}",
                stdout_of(&out),
                stderr_of(&out)
            );
        }
        // Another disk: beside the mount, on the real filesystem.
        let outside = mount.parent().unwrap().join("backup-outside");
        let backup_out = outside.join("backup");
        let key_file = outside.join("backup.key");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(&key_file, [0x5au8; 32]).unwrap();
        let backup = run_cli(
            &home,
            &repo,
            &[
                "backup",
                "create",
                "--output",
                backup_out.to_str().unwrap(),
                "--key-file",
                key_file.to_str().unwrap(),
                "--data-dir",
                data_s,
            ],
        );
        assert!(
            backup.status.success(),
            "off-disk backup at 0 bytes failed: stdout={} stderr={}",
            stdout_of(&backup),
            stderr_of(&backup)
        );
        assert!(
            !reserve.exists(),
            "the reserve is given up while the disk is full"
        );

        // Room again: the next command remakes the reserve.
        std::fs::remove_dir_all(&filler).unwrap();
        let status = run_cli(&home, &repo, &["status", "--data-dir", data_s]);
        assert!(status.status.success());
        assert!(reserve.is_file(), "the reserve is remade when roomy");
    }
}

/// P1 project limits set: the change and its audit line are one step. One
/// change, one event, no lingering obligation; with the audit log blocked
/// the commit cannot bind its line, so nothing lands and the command fails
/// honestly. A change that stands with its line still pending (the relay
/// failed after the SQL commit) settles as success instead.
#[test]
fn real_iso_diskfull_limits_change_and_audit_are_one_step() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let data = tmp.path().join("data");
    let repo = tmp.path().join("repo");
    init_git_repo(&repo);
    let project_id = setup_data_dir_and_project(&home, &data, &repo);
    let data_s = data.to_str().unwrap();

    // Normal path: one change, one event, no pending obligation.
    let set = run_cli(
        &home,
        &repo,
        &[
            "project",
            "limits",
            "set",
            "heartbeat_s=50",
            "--project",
            &project_id,
            "--actor",
            "human:test",
            "--data-dir",
            data_s,
        ],
    );
    assert!(
        set.status.success(),
        "limits set failed: stdout={} stderr={}",
        stdout_of(&set),
        stderr_of(&set)
    );
    let audit = std::fs::read_to_string(data.join("audit.log")).unwrap();
    assert_eq!(
        audit.matches("policy.limits_set").count(),
        1,
        "exactly one limits event, no relay duplicate"
    );
    assert_no_pending_obligations(&data);

    // Blocked audit: the commit cannot bind its line, so nothing lands
    // and the command says failed — failed means unchanged.
    let log_path = data.join("audit.log");
    let saved = data.join("audit.log.saved");
    std::fs::rename(&log_path, &saved).unwrap();
    std::fs::create_dir(&log_path).unwrap();
    let blocked = run_cli(
        &home,
        &repo,
        &[
            "project",
            "limits",
            "set",
            "heartbeat_s=51",
            "--project",
            &project_id,
            "--actor",
            "human:test",
            "--data-dir",
            data_s,
        ],
    );
    assert!(
        !blocked.status.success() && stderr_of(&blocked).contains("audit"),
        "limits set with blocked audit must fail honestly: {} {}",
        stdout_of(&blocked),
        stderr_of(&blocked)
    );
    // Straight SQL, no relay involved: 51 never landed, no line waits.
    let body: String = rusqlite::Connection::open(data.join("wefton.db"))
        .unwrap()
        .query_row(
            "SELECT body FROM records WHERE collection='projects' AND id=?1",
            [&project_id],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        !body.contains("\"heartbeat_s\":51"),
        "refused value 51 must not be stored: {body}"
    );
    assert_no_pending_obligations(&data);

    // The audit back in place: the next command works and still exactly
    // one event stands per change.
    std::fs::remove_dir(&log_path).unwrap();
    std::fs::rename(&saved, &log_path).unwrap();
    let show = run_cli(
        &home,
        &repo,
        &[
            "project",
            "limits",
            "show",
            "--project",
            &project_id,
            "--data-dir",
            data_s,
        ],
    );
    assert!(
        show.status.success() && stdout_of(&show).contains("50"),
        "value 50 must read back: {}",
        stdout_of(&show)
    );
    let audit = std::fs::read_to_string(data.join("audit.log")).unwrap();
    assert_eq!(
        audit.matches("policy.limits_set").count(),
        1,
        "no duplicate event from the refusal: {audit}"
    );
    assert_no_pending_obligations(&data);
}

fn pending_obligation_count(data: &Path) -> usize {
    let conn = rusqlite::Connection::open(data.join("wefton.db")).unwrap();
    conn.query_row(
        "SELECT COUNT(*) FROM records WHERE collection='audit-obligations' AND protected_pending=1",
        [],
        |row| row.get::<_, i64>(0),
    )
    .unwrap() as usize
}

fn assert_no_pending_obligations(data: &Path) {
    assert_eq!(
        pending_obligation_count(data),
        0,
        "no obligation may linger after a clean command"
    );
}

fn set_format_write_min(data: &Path, min: &str) {
    let conn = rusqlite::Connection::open(data.join("wefton.db")).unwrap();
    conn.execute(
        "UPDATE store_meta SET value=?1 WHERE key='format_write_min'",
        [min],
    )
    .unwrap();
}

/// P1 format_write_min: red-list add/remove and index build/prune refuse a
/// store a newer wefton owns, and change nothing.
#[test]
fn real_iso_diskfull_red_list_and_index_refuse_newer_store() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let data = tmp.path().join("data");
    let repo = tmp.path().join("repo");
    init_git_repo(&repo);
    let project_id = setup_data_dir_and_project(&home, &data, &repo);
    let data_s = data.to_str().unwrap();

    set_format_write_min(&data, "2");
    for args in [
        vec![
            "red-list",
            "add",
            "**/newer-store-secret.txt",
            "--actor",
            "human:test",
            "--data-dir",
            data_s,
        ],
        vec![
            "red-list",
            "remove",
            "**/newer-store-secret.txt",
            "--actor",
            "human:test",
            "--data-dir",
            data_s,
        ],
    ] {
        let out = run_cli(&home, &repo, &args);
        assert!(
            !out.status.success() && stderr_of(&out).contains("cannot be changed here"),
            "{} bypassed format_write_min=2: {} {}",
            args.join(" "),
            stdout_of(&out),
            stderr_of(&out)
        );
    }
    assert!(
        !data.join("red-list.txt").exists(),
        "no red-list file may be written on a newer store"
    );

    let build = run_cli(
        &home,
        &repo,
        &[
            "index",
            "build",
            "--repo=demo",
            "--repo-root",
            repo.to_str().unwrap(),
            "--data-dir",
            data_s,
        ],
    );
    assert!(
        !build.status.success()
            && (stdout_of(&build).contains("cannot be changed here")
                || stderr_of(&build).contains("cannot be changed here")),
        "index build bypassed format_write_min=2: {} {}",
        stdout_of(&build),
        stderr_of(&build)
    );
    assert!(
        !data.join("index/demo/CURRENT").exists(),
        "no generation may be written on a newer store"
    );
    let prune = run_cli(
        &home,
        &repo,
        &["index", "prune", "--repo=demo", "--data-dir", data_s],
    );
    assert!(
        !prune.status.success()
            && (stdout_of(&prune).contains("cannot be changed here")
                || stderr_of(&prune).contains("cannot be changed here")),
        "index prune bypassed format_write_min=2: {} {}",
        stdout_of(&prune),
        stderr_of(&prune)
    );

    // The same commands work again on a store this wefton owns.
    set_format_write_min(&data, "1");
    let add = run_cli(
        &home,
        &repo,
        &[
            "red-list",
            "add",
            "**/plain-secret.txt",
            "--actor",
            "human:test",
            "--data-dir",
            data_s,
        ],
    );
    assert!(
        add.status.success(),
        "red-list add failed on own store: {} {}",
        stdout_of(&add),
        stderr_of(&add)
    );
    let list = run_cli(
        &home,
        &repo,
        &[
            "red-list",
            "list",
            "--actor",
            "human:test",
            "--data-dir",
            data_s,
        ],
    );
    assert!(
        list.status.success() && stdout_of(&list).contains("plain-secret.txt"),
        "the added entry must list back: {}",
        stdout_of(&list)
    );
    let _ = project_id;
}

fn mode_of(path: &Path) -> u32 {
    std::fs::symlink_metadata(path)
        .unwrap_or_else(|_| panic!("mode of {}", path.display()))
        .permissions()
        .mode()
        & 0o777
}

/// P1 Group-writable: library folders arrive owner-only whatever the umask.
/// (Run this file's tests under `umask 0002` once, as CI does.)
/// index.lock, usage/spaces and review-trust are covered beside their writers.
#[test]
fn real_iso_diskfull_library_folders_are_owner_only() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let data = tmp.path().join("data");
    let repo = tmp.path().join("repo");
    init_git_repo(&repo);
    let _ = setup_data_dir_and_project(&home, &data, &repo);
    let data_s = data.to_str().unwrap();
    let out = run_cli(
        &home,
        &repo,
        &[
            "library",
            "add",
            "--id",
            "lib1",
            "--root",
            repo.to_str().unwrap(),
            "--data-dir",
            data_s,
        ],
    );
    assert!(
        out.status.success(),
        "library add failed: stdout={} stderr={}",
        stdout_of(&out),
        stderr_of(&out)
    );
    assert_eq!(mode_of(&data.join("libraries")), 0o700, "libraries/");
    assert_eq!(
        mode_of(&data.join("libraries/lib1")),
        0o700,
        "libraries/lib1/"
    );
}

/// P2 doctor: a store even reads need a newer wefton for marks the whole
/// report not ok, with the refusal message.
#[test]
fn real_iso_diskfull_doctor_flags_too_new_store() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let data = tmp.path().join("data");
    let repo = tmp.path().join("repo");
    init_git_repo(&repo);
    let _ = setup_data_dir_and_project(&home, &data, &repo);
    let data_s = data.to_str().unwrap();

    let healthy = run_cli(&home, &repo, &["doctor", "--json", "--data-dir", data_s]);
    // No whole-report assert: unrelated sections (sandbox tooling on a host
    // without bwrap) may fail there; this test pins the store section only.
    // Doctor always prints the JSON summary, whatever the exit status.
    let report: serde_json::Value = serde_json::from_slice(&healthy.stdout).unwrap();
    assert!(
        report.get("store").is_none(),
        "healthy store has no store section: {report}"
    );

    {
        let conn = rusqlite::Connection::open(data.join("wefton.db")).unwrap();
        conn.execute(
            "UPDATE store_meta SET value='2' WHERE key='format_read_min'",
            [],
        )
        .unwrap();
    }
    let sick = run_cli(&home, &repo, &["doctor", "--json", "--data-dir", data_s]);
    let report: serde_json::Value = serde_json::from_slice(&sick.stdout).unwrap();
    assert_eq!(report["ok"], false, "too-new store must fail: {report}");
    assert_eq!(report["store"]["ok"], false, "{report}");
    assert!(
        report["store"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("newer wefton")),
        "refusal message: {report}"
    );
}

/// P2 Clock jump: when the wall clock jumps behind the last pass,
/// `maintenance --if-due` reads the schedule as due and runs.
#[test]
fn real_iso_diskfull_if_due_runs_after_backward_clock_jump() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let data = tmp.path().join("data");
    let repo = tmp.path().join("repo");
    init_git_repo(&repo);
    let project_id = setup_data_dir_and_project(&home, &data, &repo);
    let data_s = data.to_str().unwrap();

    let pass = run_cli(
        &home,
        &repo,
        &[
            "maintenance",
            "--only",
            "prune",
            "--project",
            &project_id,
            "--actor",
            "human:test",
            "--data-dir",
            data_s,
        ],
    );
    assert!(
        pass.status.success(),
        "first pass failed: {} {}",
        stdout_of(&pass),
        stderr_of(&pass)
    );
    let due = run_cli(
        &home,
        &repo,
        &[
            "maintenance",
            "--if-due",
            "--json",
            "--project",
            &project_id,
            "--actor",
            "human:test",
            "--data-dir",
            data_s,
        ],
    );
    assert!(
        due.status.success(),
        "--if-due failed: {} {}",
        stdout_of(&due),
        stderr_of(&due)
    );
    let report = if_due_outcome(&due.stdout);
    assert_eq!(
        report["outcome"], "not_due",
        "a fresh pass must read not due: {report}"
    );

    // The wall clock jumps a day back: the stored pass now lies ahead.
    let ahead = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 86_400;
    {
        let conn = rusqlite::Connection::open(data.join("wefton.db")).unwrap();
        let body: String = conn
            .query_row(
                "SELECT body FROM records WHERE collection='maintenance-last-pass' AND id=?1",
                [&project_id],
                |row| row.get(0),
            )
            .expect("last-pass record");
        let mut json: serde_json::Value = serde_json::from_str(&body).unwrap();
        json["pass_at_secs"] = serde_json::Value::from(ahead);
        json["pass_at_nanos"] = serde_json::Value::from(0);
        conn.execute(
            "UPDATE records SET body=?1 WHERE collection='maintenance-last-pass' AND id=?2",
            [
                rusqlite::types::Value::Text(serde_json::to_string(&json).unwrap()),
                rusqlite::types::Value::Text(project_id.clone()),
            ],
        )
        .unwrap();
    }
    let jumped = run_cli(
        &home,
        &repo,
        &[
            "maintenance",
            "--if-due",
            "--json",
            "--project",
            &project_id,
            "--actor",
            "human:test",
            "--data-dir",
            data_s,
        ],
    );
    assert!(
        jumped.status.success(),
        "--if-due after the jump failed: {} {}",
        stdout_of(&jumped),
        stderr_of(&jumped)
    );
    let report = if_due_outcome(&jumped.stdout);
    assert_eq!(
        report["outcome"], "ran",
        "a backward jump must read due: {report}"
    );
    let again = run_cli(
        &home,
        &repo,
        &[
            "maintenance",
            "--if-due",
            "--json",
            "--project",
            &project_id,
            "--actor",
            "human:test",
            "--data-dir",
            data_s,
        ],
    );
    assert!(again.status.success(), "{}", stderr_of(&again));
    assert_eq!(
        if_due_outcome(&again.stdout)["outcome"],
        "not_due",
        "the completed pass must re-arm the normal interval"
    );
}

/// P2 local_hostname: with no `$HOSTNAME` (as in systemd/cron/clean
/// environments; the child env is cleared), a dead legacy index lock whose
/// holder names this machine's kernel hostname is reclaimed, not live forever.
#[test]
fn real_iso_diskfull_dead_index_lock_reclaimed_with_kernel_hostname() {
    if !require_bwrap_or_skip("real_iso_diskfull_dead_index_lock_reclaimed_with_kernel_hostname") {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let data = tmp.path().join("data");
    let repo = tmp.path().join("repo");
    init_git_repo(&repo);
    let _ = setup_data_dir_and_project(&home, &data, &repo);
    let data_s = data.to_str().unwrap();

    let first = run_cli(
        &home,
        &repo,
        &[
            "index",
            "build",
            "--repo=demo",
            "--repo-root",
            repo.to_str().unwrap(),
            "--data-dir",
            data_s,
        ],
    );
    assert!(
        first.status.success(),
        "first index build failed: {} {}",
        stdout_of(&first),
        stderr_of(&first)
    );
    // A dead build's legacy lock dir: the holder is gone, the host is this
    // machine's kernel name (what the old writer recorded).
    let mut dead = Command::new("/bin/true").spawn().expect("spawn true");
    let dead_pid = dead.id();
    dead.wait().expect("reap true");
    assert!(
        !Path::new(&format!("/proc/{dead_pid}")).exists(),
        "the holder {dead_pid} must read dead"
    );
    let host = std::fs::read_to_string("/proc/sys/kernel/hostname")
        .unwrap()
        .trim()
        .to_owned();
    let lock_dir = data.join("index/demo/.lock");
    if lock_dir.is_file() {
        std::fs::remove_file(&lock_dir).unwrap();
    }
    std::fs::create_dir_all(&lock_dir).unwrap();
    std::fs::write(
        lock_dir.join("holder.json"),
        serde_json::json!({
            "pid": dead_pid,
            "proc_starttime_ticks": 1,
            "host": host,
        })
        .to_string(),
    )
    .unwrap();

    let build = run_cli(
        &home,
        &repo,
        &[
            "index",
            "build",
            "--repo=demo",
            "--repo-root",
            repo.to_str().unwrap(),
            "--data-dir",
            data_s,
        ],
    );
    assert!(
        build.status.success(),
        "build behind a dead same-host lock failed (no $HOSTNAME): {} {}",
        stdout_of(&build),
        stderr_of(&build)
    );
    assert!(
        !lock_dir.is_dir(),
        "the dead legacy lock dir is migrated away"
    );
}

/// The installed refresh must leave both a real unrecorded worktree
/// and a similarly named folder with an unrelated lock alone.
#[test]
fn real_iso_diskfull_refresh_sweeps_crashed_export_but_not_live_one() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let data = tmp.path().join("data");
    let repo = tmp.path().join("repo");
    init_git_repo(&repo);
    let project_id = setup_data_dir_and_project(&home, &data, &repo);
    let data_s = data.to_str().unwrap();
    let tmpdir = data.join("tmp");
    std::fs::create_dir_all(&tmpdir).unwrap();

    let head = Command::new("git")
        .args(["-C", repo.to_str().unwrap(), "rev-parse", "HEAD"])
        .output()
        .unwrap();
    let commit = String::from_utf8_lossy(&head.stdout).trim().to_owned();
    // A worktree made by somebody else. No program-owned record.
    let stale = tmpdir.join("main-proj-42424242-1");
    let added = Command::new("git")
        .args([
            "-C",
            repo.to_str().unwrap(),
            "worktree",
            "add",
            "--detach",
            stale.to_str().unwrap(),
            &commit,
        ])
        .output()
        .unwrap();
    assert!(added.status.success(), "worktree add failed: {added:?}");
    std::fs::write(stale.join("unsaved"), b"mine").unwrap();
    let notes = tmpdir.join("main-notes");
    std::fs::create_dir(&notes).unwrap();
    std::fs::write(notes.join("unsaved"), b"private").unwrap();
    // A live folder elsewhere: its lock is held right here in the test.
    let live = tmpdir.join("main-proj-42424243-1");
    std::fs::create_dir_all(&live).unwrap();
    let live_lock = std::fs::File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(live.join(".wefton-export.lock"))
        .unwrap();
    live_lock.try_lock().expect("hold the live lock");

    let registrations = || {
        let out = Command::new("git")
            .current_dir(&repo)
            .args(["worktree", "list", "--porcelain"])
            .output()
            .unwrap();
        assert!(out.status.success());
        stdout_of(&out)
    };
    let before = registrations();
    let refresh = run_cli(
        &home,
        &repo,
        &[
            "project",
            "checks",
            "refresh",
            "--project",
            &project_id,
            "--actor",
            "human:test",
            "--data-dir",
            data_s,
        ],
    );
    assert!(
        refresh.status.success(),
        "refresh failed: stdout={} stderr={}",
        stdout_of(&refresh),
        stderr_of(&refresh)
    );
    assert_eq!(std::fs::read(stale.join("unsaved")).unwrap(), b"mine");
    assert_eq!(std::fs::read(notes.join("unsaved")).unwrap(), b"private");
    assert!(live.exists(), "the live export survives the sweep");
    let summary: serde_json::Value = serde_json::from_slice(&refresh.stdout).unwrap();
    assert_eq!(summary["main"], commit);
    assert!(before.contains("main-proj-42424242-1"));
    assert_eq!(
        registrations(),
        before,
        "refresh leaked or removed a registration"
    );
    for entry in tmpdir.read_dir().unwrap().take(512) {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy();
        if name.starts_with("main-") || name.starts_with(".main-") {
            assert!(
                path == stale || path == notes || path == live,
                "leftover export {path:?}"
            );
        }
    }
    drop(live_lock);
}

/// Item 3 siblings: open, checks set and mod use commit with their audit
/// lines (sandbox has no CLI; rollback is covered beside the store).
#[test]
fn real_iso_diskfull_atomic_siblings_commit_with_their_audit_lines() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let data = tmp.path().join("data");
    let repo = tmp.path().join("repo");
    init_git_repo(&repo);
    let project_id = setup_data_dir_and_project(&home, &data, &repo);
    let data_s = data.to_str().unwrap();

    let repo2 = tmp.path().join("repo2");
    init_git_repo(&repo2);
    let open = run_cli(
        &home,
        &repo2,
        &[
            "project",
            "open",
            "--name",
            "second",
            "--repo",
            repo2.to_str().unwrap(),
            "--actor",
            "human:test",
            "--data-dir",
            data_s,
        ],
    );
    assert!(
        open.status.success(),
        "second open failed: {} {}",
        stdout_of(&open),
        stderr_of(&open)
    );
    let checks_file = tmp.path().join("checks.json");
    std::fs::write(&checks_file, r#"{"lint":{"argv":["sh","lint.sh"]}}"#).unwrap();
    let set = run_cli(
        &home,
        &repo,
        &[
            "project",
            "checks",
            "set",
            "--project",
            &project_id,
            "--file",
            checks_file.to_str().unwrap(),
            "--actor",
            "human:test",
            "--data-dir",
            data_s,
        ],
    );
    assert!(
        set.status.success(),
        "checks set failed: {} {}",
        stdout_of(&set),
        stderr_of(&set)
    );
    let copied = tmp.path().join("mymod");
    let copy = run_cli(
        &home,
        &repo,
        &["mod", "copy", "builtin", copied.to_str().unwrap()],
    );
    assert!(
        copy.status.success(),
        "mod copy failed: {} {}",
        stdout_of(&copy),
        stderr_of(&copy)
    );
    let used = run_cli(
        &home,
        &repo,
        &[
            "mod",
            "use",
            copied.to_str().unwrap(),
            "--project",
            &project_id,
            "--actor",
            "human:test",
            "--data-dir",
            data_s,
        ],
    );
    assert!(
        used.status.success(),
        "mod use failed: {} {}",
        stdout_of(&used),
        stderr_of(&used)
    );

    let audit = std::fs::read_to_string(data.join("audit.log")).unwrap();
    for action in ["project.open", "policy.checks_set", "policy.mod_set"] {
        assert!(
            audit.contains(action),
            "audit line {action} missing: {audit}"
        );
    }
    assert_no_pending_obligations(&data);
}

#[test]
fn real_iso_diskfull_index_uses_project_main_away_from_head() {
    if !require_bwrap_or_skip("real_iso_diskfull_index_uses_project_main_away_from_head") {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let data = tmp.path().join("data");
    let repo = tmp.path().join("repo");
    init_git_repo(&repo);
    let project_id = setup_data_dir_and_project(&home, &data, &repo);
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(&repo)
            .args(["-c", "user.name=t", "-c", "user.email=t@e.invalid"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {}", stderr_of(&out));
        stdout_of(&out).trim().to_owned()
    };
    let main = git(&["rev-parse", "main"]);
    git(&["checkout", "-qb", "work"]);
    std::fs::write(repo.join("a.txt"), "work in progress\n").unwrap();
    git(&["commit", "-qam", "draft"]);
    assert_ne!(git(&["rev-parse", "HEAD"]), main);
    let built = run_cli(
        &home,
        &repo,
        &[
            "index",
            "build",
            &format!("--repo={project_id}"),
            "--repo-root",
            repo.to_str().unwrap(),
            "--data-dir",
            data.to_str().unwrap(),
        ],
    );
    assert!(built.status.success(), "{built:?}");
    let pointer = data.join("index").join(project_id).join("CURRENT");
    use std::io::Read;
    let file = std::fs::File::open(pointer).unwrap();
    let current: serde_json::Value = serde_json::from_reader(file.take(64 * 1024)).unwrap();
    assert_eq!(current["commit"], main, "base must follow project main");
}

/// R8 JOIN: the raw `maintenance-last-pass` row for a project, if any.
fn last_pass_body(data: &Path, project: &str) -> Option<serde_json::Value> {
    let conn = rusqlite::Connection::open(data.join("wefton.db")).unwrap();
    let body: String = conn
        .query_row(
            "SELECT body FROM records WHERE collection='maintenance-last-pass' AND id=?1",
            rusqlite::params![project],
            |row| row.get(0),
        )
        .ok()?;
    Some(serde_json::from_str(&body).unwrap())
}

fn write_last_pass_body(data: &Path, project: &str, json: &serde_json::Value) {
    let conn = rusqlite::Connection::open(data.join("wefton.db")).unwrap();
    conn.execute(
        "UPDATE records SET body=?1 WHERE collection='maintenance-last-pass' AND id=?2",
        [
            rusqlite::types::Value::Text(serde_json::to_string(json).unwrap()),
            rusqlite::types::Value::Text(project.to_string()),
        ],
    )
    .unwrap();
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// A failed pass never counts as a pass. One
/// failed `maintenance.pass` audit event (the exact shape a failed manual
/// pass appends: gate, ok=false, parts) and no store record: `--if-due`
/// still reads due and runs. Without the ok=false skip, the failed pass
/// would read as the last pass and the schedule would stay not due.
#[test]
fn real_iso_diskfull_join_failed_pass_does_not_count_as_a_pass() {
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::audit::AuditPort as _;
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let data = tmp.path().join("data");
    let repo = tmp.path().join("repo");
    init_git_repo(&repo);
    let project_id = setup_data_dir_and_project(&home, &data, &repo);
    let data_s = data.to_str().unwrap();
    assert!(
        last_pass_body(&data, &project_id).is_none(),
        "no pass ran yet, so no pass is indexed"
    );
    std::fs::create_dir_all(data.join("locks")).unwrap();
    let log = wefton_storage::st_audit_log::open_audit_log(
        wefton_storage::st_audit_log::AuditLogOptions {
            file: data.join("audit.log"),
            lock_timeout: std::time::Duration::from_secs(5),
            max_segment_bytes: 5_000_000,
        },
    );
    let failed = wefton_state_ports::audit::sanitize_audit_event(
        "human:test",
        "maintenance.pass",
        &JsonValue::String(project_id.clone()),
        &JsonValue::Null,
        &JsonValue::Object(BTreeMap::from([
            ("gate".to_string(), JsonValue::String("MAINT".to_string())),
            (
                "actor".to_string(),
                JsonValue::String("human:test".to_string()),
            ),
            ("ok".to_string(), JsonValue::Bool(false)),
            (
                "parts".to_string(),
                JsonValue::Array(vec![JsonValue::Object(BTreeMap::from([
                    ("part".to_string(), JsonValue::String("prune".to_string())),
                    ("ok".to_string(), JsonValue::Bool(false)),
                    ("skipped".to_string(), JsonValue::Null),
                    (
                        "reason".to_string(),
                        JsonValue::String("retention_evidence_unreadable".to_string()),
                    ),
                ]))]),
            ),
        ])),
        &wefton_foundation::redact::held_value_registry(),
    )
    .expect("sanitize the failed pass event");
    log.append(&failed, &mut |_| {})
        .expect("append the failed pass");
    let due = run_cli(
        &home,
        &repo,
        &[
            "maintenance",
            "--if-due",
            "--json",
            "--project",
            &project_id,
            "--actor",
            "human:test",
            "--data-dir",
            data_s,
        ],
    );
    assert!(
        due.status.success(),
        "--if-due failed: {} {}",
        stdout_of(&due),
        stderr_of(&due)
    );
    let report = if_due_outcome(&due.stdout);
    assert_eq!(
        report["outcome"], "ran",
        "a failed pass is not a pass, so the schedule reads due: {report}"
    );
}

/// The audit line of an indexed pass lands
/// after the pass, so the due-check reads newest-first and stops at the
/// indexed marker instead of taking the later audit time. A pass runs,
/// then its index is backdated: the schedule reads the index, not the
/// fresh audit line. Without the newest-first stop, the fresh audit line
/// would win and the schedule would stay not due with a fresh lastPassAt.
#[test]
fn real_iso_diskfull_join_late_audit_line_does_not_move_due_time() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let data = tmp.path().join("data");
    let repo = tmp.path().join("repo");
    init_git_repo(&repo);
    let project_id = setup_data_dir_and_project(&home, &data, &repo);
    let data_s = data.to_str().unwrap();
    let if_due = |home: &Path, repo: &Path| {
        run_cli(
            home,
            repo,
            &[
                "maintenance",
                "--if-due",
                "--json",
                "--project",
                &project_id,
                "--actor",
                "human:test",
                "--data-dir",
                data_s,
            ],
        )
    };
    let pass = run_cli(
        &home,
        &repo,
        &[
            "maintenance",
            "--only",
            "prune",
            "--project",
            &project_id,
            "--actor",
            "human:test",
            "--data-dir",
            data_s,
        ],
    );
    assert!(
        pass.status.success(),
        "first pass failed: {} {}",
        stdout_of(&pass),
        stderr_of(&pass)
    );
    // Two days back: due, even though the audit line is seconds old.
    let mut json = last_pass_body(&data, &project_id).expect("last-pass record");
    json["pass_at_secs"] = serde_json::Value::from(now_secs() - 2 * 86_400);
    write_last_pass_body(&data, &project_id, &json);
    let due = if_due(&home, &repo);
    assert!(
        due.status.success(),
        "--if-due failed: {} {}",
        stdout_of(&due),
        stderr_of(&due)
    );
    assert_eq!(
        if_due_outcome(&due.stdout)["outcome"],
        "ran",
        "the backdated index reads due, not the fresh audit line"
    );
    // Just short of the 6 h interval: not due, and lastPassAt is the
    // backdated index, not the fresh audit line.
    let mut json = last_pass_body(&data, &project_id).expect("last-pass record");
    let backdated = now_secs() - 6 * 3600 + 300;
    json["pass_at_secs"] = serde_json::Value::from(backdated);
    write_last_pass_body(&data, &project_id, &json);
    let due = if_due(&home, &repo);
    assert!(
        due.status.success(),
        "--if-due failed: {} {}",
        stdout_of(&due),
        stderr_of(&due)
    );
    let report = if_due_outcome(&due.stdout);
    assert_eq!(
        report["outcome"], "not_due",
        "300 s short of the interval reads not due: {report}"
    );
    assert_eq!(
        report["lastPassAt"].as_u64(),
        Some(backdated),
        "lastPassAt is the index, not the later audit line: {report}"
    );
}

/// An unreadable stored pass time is answered
/// with `maintenance_clock_invalid`, but it never wedges cleaning: the
/// failing run already repairs the record, so the next run succeeds.
/// Without the answer the broken run would succeed silently; without the
/// repair every later run would fail the same way.
#[test]
fn real_iso_diskfull_join_unreadable_pass_time_is_reported_and_repaired() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let data = tmp.path().join("data");
    let repo = tmp.path().join("repo");
    init_git_repo(&repo);
    let project_id = setup_data_dir_and_project(&home, &data, &repo);
    let data_s = data.to_str().unwrap();
    let only_prune = |home: &Path, repo: &Path| {
        run_cli(
            home,
            repo,
            &[
                "maintenance",
                "--only",
                "prune",
                "--project",
                &project_id,
                "--actor",
                "human:test",
                "--data-dir",
                data_s,
            ],
        )
    };
    let pass = only_prune(&home, &repo);
    assert!(
        pass.status.success(),
        "first pass failed: {} {}",
        stdout_of(&pass),
        stderr_of(&pass)
    );
    // Corrupt the stored time the way a torn write would: the nanos field
    // is gone, so the record no longer reads as a time.
    let mut json = last_pass_body(&data, &project_id).expect("last-pass record");
    json.as_object_mut().unwrap().remove("pass_at_nanos");
    write_last_pass_body(&data, &project_id, &json);
    // The read side fails closed and repairs nothing.
    let due = run_cli(
        &home,
        &repo,
        &[
            "maintenance",
            "--if-due",
            "--json",
            "--project",
            &project_id,
            "--actor",
            "human:test",
            "--data-dir",
            data_s,
        ],
    );
    assert!(
        !due.status.success(),
        "--if-due must fail closed on an unreadable pass time: {}",
        stdout_of(&due)
    );
    // The write side answers the fault and repairs the record in one run.
    let before = now_secs();
    let broken = only_prune(&home, &repo);
    let after = now_secs();
    let text = stdout_of(&broken) + &stderr_of(&broken);
    assert!(
        !broken.status.success() && text.contains("maintenance_clock_invalid"),
        "the broken run must answer maintenance_clock_invalid: {text}"
    );
    let json = last_pass_body(&data, &project_id).expect("last-pass record");
    let secs = json["pass_at_secs"].as_u64().expect("repaired secs");
    assert!(
        (before..=after).contains(&secs) && json.get("pass_at_nanos").is_some(),
        "the failing run repairs the record: {json}"
    );
    // Cleaning is never wedged: the very next run succeeds.
    let again = only_prune(&home, &repo);
    assert!(
        again.status.success(),
        "the run after the repair failed: {} {}",
        stdout_of(&again),
        stderr_of(&again)
    );
}

/// A stored pass time past the completion
/// moment (the clock was set back after the pass) is replaced, not kept.
/// Without the completion comparison the future time would be kept and
/// every later run would read due again instead of re-arming.
#[test]
fn real_iso_diskfull_join_set_back_clock_replaces_future_pass_time() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let data = tmp.path().join("data");
    let repo = tmp.path().join("repo");
    init_git_repo(&repo);
    let project_id = setup_data_dir_and_project(&home, &data, &repo);
    let data_s = data.to_str().unwrap();
    let if_due = |home: &Path, repo: &Path| {
        run_cli(
            home,
            repo,
            &[
                "maintenance",
                "--if-due",
                "--json",
                "--project",
                &project_id,
                "--actor",
                "human:test",
                "--data-dir",
                data_s,
            ],
        )
    };
    let pass = run_cli(
        &home,
        &repo,
        &[
            "maintenance",
            "--only",
            "prune",
            "--project",
            &project_id,
            "--actor",
            "human:test",
            "--data-dir",
            data_s,
        ],
    );
    assert!(
        pass.status.success(),
        "first pass failed: {} {}",
        stdout_of(&pass),
        stderr_of(&pass)
    );
    // The wall clock jumps a day back: the stored pass now lies ahead.
    let mut json = last_pass_body(&data, &project_id).expect("last-pass record");
    json["pass_at_secs"] = serde_json::Value::from(now_secs() + 86_400);
    json["pass_at_nanos"] = serde_json::Value::from(0);
    write_last_pass_body(&data, &project_id, &json);
    let before = now_secs();
    let jumped = if_due(&home, &repo);
    let after = now_secs();
    assert!(
        jumped.status.success(),
        "--if-due after the jump failed: {} {}",
        stdout_of(&jumped),
        stderr_of(&jumped)
    );
    assert_eq!(
        if_due_outcome(&jumped.stdout)["outcome"],
        "ran",
        "a backward jump must read due"
    );
    let json = last_pass_body(&data, &project_id).expect("last-pass record");
    let secs = json["pass_at_secs"].as_u64().expect("stored secs");
    assert!(
        (before..=after).contains(&secs),
        "the future time is replaced by the completed pass time, not kept: {secs}"
    );
    let again = if_due(&home, &repo);
    assert!(again.status.success(), "{}", stderr_of(&again));
    assert_eq!(
        if_due_outcome(&again.stdout)["outcome"],
        "not_due",
        "the completed pass must re-arm the normal interval"
    );
}

#[path = "diskfull_cures/pressure.rs"]
mod pressure;

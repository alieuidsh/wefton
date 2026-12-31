//! The build cache's limits, what is removed first, and what `status`
//! and `doctor` say, through the installed commands. Sizes are set with
//! the project's limits, so a few MB are enough.
#![cfg(target_os = "linux")]

use serde_json::Value;
use std::fs::{self, File};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::{Duration, UNIX_EPOCH};
use wefton_host_state::cargo_targets;

const PROJECT: &str = "project_6c23456789abcdef0123456789abcdef";
const OTHER: &str = "project_6d23456789abcdef0123456789abcdef";
const MIB: usize = 1024 * 1024;

struct Fixture {
    _harness: crate::harness::Prod,
    data: PathBuf,
}

fn fixture() -> Fixture {
    let mut base = std::env::current_exe().expect("test executable path");
    base.pop();
    // The cache refuses a memory file system, so it lives beside the build.
    let base = base.join("build-cache");
    fs::create_dir_all(&base).unwrap();
    let harness = crate::harness::Prod::new_in(&base.canonicalize().unwrap());
    harness.seed_project(PROJECT);
    harness.seed_project(OTHER);
    let data = harness.data_dir().canonicalize().unwrap();
    fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
    Fixture {
        _harness: harness,
        data,
    }
}

fn run(data: &Path, args: &[&str]) -> Output {
    crate::harness::mcp_cmd::isolated_command(data, data)
        .args(args)
        .output()
        .unwrap()
}

/// Limits are given in MB; the setting itself is in GB.
fn set_limits(data: &Path, project: &str, per_project: f64, total: f64) {
    let per_project = format!("retention.build_cache_project_gb={}", per_project / 1024.0);
    let total = format!("retention.build_cache_total_gb={}", total / 1024.0);
    let output = run(
        data,
        &[
            "project",
            "limits",
            "set",
            &per_project,
            &total,
            "--project",
            project,
            "--actor",
            "human:operator",
        ],
    );
    assert!(output.status.success(), "{output:?}");
}

fn maintain(data: &Path, project: &str) {
    let output = run(
        data,
        &[
            "maintenance",
            "--json",
            "--only",
            "worktrees",
            "--project",
            project,
            "--actor",
            "human:operator",
        ],
    );
    assert!(output.status.success(), "{output:?}");
}

fn age(path: &Path, seconds: u64) {
    File::open(path)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs(seconds))
        .unwrap();
}

fn slot(data: &Path, project: &str, label: &str) -> PathBuf {
    let worktree = data.join("cache-worktrees").join(label);
    fs::create_dir_all(&worktree).unwrap();
    let target = cargo_targets::prepare(data, project, &worktree).unwrap();
    target.path().to_path_buf()
}

/// One compiled unit of `size` bytes, last used at `used`.
fn unit(target: &Path, name: &str, hash: u8, size: usize, used: u64) -> [PathBuf; 2] {
    let id = format!("{name}-{hash:016x}");
    let profile = target.join("debug");
    let fingerprint = profile.join(".fingerprint").join(&id);
    let deps = profile.join("deps");
    fs::create_dir_all(&fingerprint).unwrap();
    fs::create_dir_all(&deps).unwrap();
    let library = deps.join(format!("lib{id}.rlib"));
    fs::write(fingerprint.join("lib"), b"f").unwrap();
    fs::write(&library, vec![1_u8; size]).unwrap();
    for path in [&fingerprint.join("lib"), &fingerprint, &library] {
        age(path, used);
    }
    [fingerprint, library]
}

/// A slot of one unit of 1.5 MB, last used at `used`.
fn filled(data: &Path, project: &str, label: &str, used: u64) -> PathBuf {
    let target = slot(data, project, label);
    unit(&target, "dep", 1, MIB + MIB / 2, used);
    age(target.parent().unwrap(), used);
    target
}

fn reports(data: &Path, command: &[&str]) -> Vec<Value> {
    let output = run(data, command);
    let text = String::from_utf8_lossy(&output.stdout);
    let value: Value =
        serde_json::from_str(&text).unwrap_or_else(|error| panic!("{error}: {output:?}"));
    value["buildCache"].as_array().cloned().unwrap_or_default()
}

#[test]
fn least_recently_used_slot_goes_and_the_second_time_brings_a_hint() {
    let fx = fixture();
    set_limits(&fx.data, PROJECT, 2.0, 100.0);
    let old = filled(&fx.data, PROJECT, "old", 10);
    let kept = filled(&fx.data, PROJECT, "current", 20);
    maintain(&fx.data, PROJECT);
    assert!(!old.exists() && kept.is_dir());
    let status = reports(&fx.data, &["status"]);
    assert_eq!(status.len(), 1, "{status:?}");
    assert_eq!(status[0]["limitBytes"], 2 * MIB as u64);
    assert!(status[0]["bytes"].as_u64().unwrap() <= 2 * MIB as u64);
    assert_eq!(status[0]["lastEviction"]["reason"], "project_limit");
    assert!(status[0]["hint"].is_null(), "{status:?}");

    let newer = filled(&fx.data, PROJECT, "newer", 30);
    maintain(&fx.data, PROJECT);
    assert!(!kept.exists() && newer.is_dir());
    let status = reports(&fx.data, &["status"]);
    let hint = status[0]["hint"].as_str().expect("hint");
    assert!(hint.contains("retention.build_cache_project_gb"), "{hint}");
    let doctor = reports(&fx.data, &["doctor", "--no-canary"]);
    assert_eq!(doctor, status);
}

#[test]
fn status_human_names_the_build_cache_numbers() {
    let fx = fixture();
    set_limits(&fx.data, PROJECT, 2.0, 100.0);
    let old = filled(&fx.data, PROJECT, "old", 10);
    let kept = filled(&fx.data, PROJECT, "current", 20);
    maintain(&fx.data, PROJECT);
    assert!(!old.exists() && kept.is_dir());
    let output = run(&fx.data, &["status", "--human"]);
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text
        .lines()
        .find(|line| line.contains("build cache / 建置快取"))
        .expect("human cache line: {text}")
        .to_owned();
    assert!(line.contains(PROJECT), "{line}");
    assert!(line.contains("MB of"), "{line}");
    assert!(line.contains("project_limit"), "{line}");

    // The second eviction brings the hint, indented below the line.
    let newer = filled(&fx.data, PROJECT, "newer", 30);
    maintain(&fx.data, PROJECT);
    assert!(!kept.exists() && newer.is_dir());
    let output = run(&fx.data, &["status", "--human"]);
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("retention.build_cache_project_gb"), "{text}");
}

#[test]
fn kept_slot_over_its_own_cap_is_cleared_by_maintenance() {
    let fx = fixture();
    set_limits(&fx.data, PROJECT, 2.5, 100.0);
    let target = slot(&fx.data, PROJECT, "current");
    unit(&target, "old", 1, MIB, 10);
    unit(&target, "mid", 2, MIB, 20);
    unit(&target, "new", 3, MIB, 30);
    maintain(&fx.data, PROJECT);
    assert!(!target.exists());
    let status = reports(&fx.data, &["status"]);
    assert_eq!(status[0]["lastEviction"]["reason"], "project_limit");
}

#[test]
fn a_cache_in_use_is_not_touched() {
    let fx = fixture();
    set_limits(&fx.data, PROJECT, 1.0, 100.0);
    let worktree = fx.data.join("cache-worktrees/held");
    fs::create_dir_all(&worktree).unwrap();
    let held = cargo_targets::prepare(&fx.data, PROJECT, &worktree).unwrap();
    let first = unit(held.path(), "a", 1, MIB, 10);
    let second = unit(held.path(), "b", 2, MIB, 20);
    age(held.path().parent().unwrap(), 10);
    filled(&fx.data, PROJECT, "current", 30);
    maintain(&fx.data, PROJECT);
    assert!(first.iter().chain(&second).all(|path| path.exists()));
}

#[test]
fn the_total_limit_holds_across_projects() {
    let fx = fixture();
    set_limits(&fx.data, PROJECT, 100.0, 2.0);
    let other = filled(&fx.data, OTHER, "other", 10);
    let mine = filled(&fx.data, PROJECT, "mine", 20);
    maintain(&fx.data, PROJECT);
    assert!(!other.exists() && mine.is_dir());
}

#[test]
fn parts_that_cannot_be_read_do_not_fail_the_pass() {
    let fx = fixture();
    set_limits(&fx.data, PROJECT, 1.0, 100.0);
    // An older slot in use whose parts cannot be walked: it is never
    // touched (neither repaired nor measured whole), and trimming and
    // eviction skip it without failing the pass.
    let worktree = fx.data.join("cache-worktrees").join("unreadable");
    fs::create_dir_all(&worktree).unwrap();
    let held = cargo_targets::prepare(&fx.data, PROJECT, &worktree).unwrap();
    let unreadable = held.path().to_path_buf();
    let blocked = unreadable.join("debug/.fingerprint/blocked-0000000000000001");
    fs::create_dir_all(&blocked).unwrap();
    fs::write(blocked.join("lib"), b"f").unwrap();
    fs::set_permissions(&blocked, fs::Permissions::from_mode(0o000)).unwrap();
    age(unreadable.parent().unwrap(), 5);
    // A newer, free slot can still be cleaned during this pass.
    let target = filled(&fx.data, PROJECT, "current", 30);
    let output = run(
        &fx.data,
        &[
            "maintenance",
            "--json",
            "--only",
            "worktrees",
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
        ],
    );
    assert!(output.status.success(), "{output:?}");
    assert!(!target.exists());
    assert!(blocked.is_dir(), "the slot in use keeps its parts");
    assert_eq!(
        blocked.metadata().unwrap().mode() & 0o7777,
        0o000,
        "the slot in use keeps its modes"
    );
    drop(held);
    fs::set_permissions(&blocked, fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn an_eviction_cut_off_by_a_crash_is_finished_later() {
    let fx = fixture();
    set_limits(&fx.data, PROJECT, 100.0, 100.0);
    let kept = filled(&fx.data, PROJECT, "kept", 10);
    let project_dir = kept.parent().unwrap().parent().unwrap().to_path_buf();
    let half = project_dir.join("ab".repeat(32));
    let trash = fx.data.join("cargo-targets-evicted");
    let staged = trash.join("staged");
    for dir in [&half, &staged] {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .unwrap();
    }
    let staged_slot = staged.join("slot");
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&staged_slot)
        .unwrap();
    let locked = staged_slot.join("target");
    fs::DirBuilder::new().mode(0o500).create(&locked).unwrap();
    let meta = staged_slot.metadata().unwrap();
    let moved = trash.join(format!(
        "{}-{}-{}-{}",
        "12".repeat(32),
        "34".repeat(32),
        meta.dev(),
        meta.ino()
    ));
    fs::rename(staged, &moved).unwrap();
    maintain(&fx.data, PROJECT);
    assert!(!half.exists() && !moved.exists());
    assert!(kept.is_dir());
}

/// Only what the cache made goes: a folder of the user's that carries one
/// of its names, as when the data folder is the home or a project, stays.
#[test]
fn folders_the_cache_did_not_make_stay() {
    let fx = fixture();
    set_limits(&fx.data, PROJECT, 100.0, 100.0);
    let kept = filled(&fx.data, PROJECT, "kept", 10);
    let project_dir = kept.parent().unwrap().parent().unwrap().to_path_buf();
    let mine = [
        fx.data.join("cargo-targets-evicted/photos/summer.jpg"),
        fx.data
            .join("cargo-targets-evicted")
            .join(format!("{}-{}-1-2", "ab".repeat(32), "cd".repeat(32)))
            .join("letter.txt"),
        project_dir.join("ef".repeat(32)).join("thesis.txt"),
    ];
    for file in &mine {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(file.parent().unwrap())
            .unwrap();
        fs::write(file, b"mine").unwrap();
    }
    maintain(&fx.data, PROJECT);
    for file in &mine {
        assert!(file.exists(), "removed {}", file.display());
    }
}

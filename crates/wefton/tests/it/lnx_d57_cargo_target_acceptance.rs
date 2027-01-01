//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use serde_json::Value;
use std::fs::{self, File};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::{Duration, UNIX_EPOCH};
use wefton_host_state::cargo_targets;

const PROJECT: &str = "project_4123456789abcdef0123456789abcdef";
const OTHER_PROJECT: &str = "project_5123456789abcdef0123456789abcdef";
const GIB: u64 = 1024 * 1024 * 1024;

#[test]
fn lnx_d57_target_pruned_with_worktree() {
    let h = crate::harness::Prod::new_in(&on_disk_root());
    h.seed_project(PROJECT);
    large_limits(&h);
    let data = h.data_dir().canonicalize().unwrap();
    fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
    let worktree = data.join("d57-worktrees/orphan");
    fs::create_dir_all(&worktree).unwrap();
    let held = cargo_targets::prepare(&data, PROJECT, &worktree).unwrap();
    let target = held.path().to_path_buf();
    fs::remove_dir_all(worktree).unwrap();
    let (output, part) = maintenance(&data);
    assert!(output.status.success(), "{output:?}");
    assert!(part["cargoTargetsRemoved"].is_null());
    assert!(
        target.is_dir(),
        "maintenance must retain an active target lease"
    );
    drop(held);

    let (output, part) = maintenance(&data);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        part["cargoTargetsRemoved"],
        serde_json::json!([target.strip_prefix(&data).unwrap()]),
        "the installed worktrees pass reports the removed target"
    );
    assert!(!target.exists(), "the orphan's target directory is gone");

    let mut targets = Vec::new();
    for index in 0..8 {
        let (_, target) = cache(&data, &format!("live-{index}"));
        File::create(target.join("cache"))
            .unwrap()
            .set_len(4 * GIB - 4096)
            .unwrap();
        File::open(target.parent().unwrap())
            .unwrap()
            .set_modified(UNIX_EPOCH + Duration::from_secs(index + 1))
            .unwrap();
        targets.push(target);
    }
    let (_, oversized) = cache(&data, "oversized");
    File::create(oversized.join("cache"))
        .unwrap()
        .set_len(25 * GIB)
        .unwrap();
    let (output, part) = maintenance(&data);
    assert!(output.status.success(), "{output:?}");
    let mut removed = vec![oversized.strip_prefix(&data).unwrap()];
    removed.extend(
        targets[..2]
            .iter()
            .map(|target| target.strip_prefix(&data).unwrap()),
    );
    assert_eq!(part["cargoTargetsRemoved"], serde_json::json!(removed));
    assert!(targets[2..].iter().all(|target| target.is_dir()));
    assert!(
        !oversized.exists(),
        "a free slot over its own cap is cleared"
    );
}

#[test]
fn lnx_d57_target_prune_refuses_symlink() {
    let h = crate::harness::Prod::new_in(&on_disk_root());
    h.seed_project(PROJECT);
    let data = h.data_dir().canonicalize().unwrap();
    fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
    let (worktree, target) = cache(&data, "refuse-link");
    let sentinel = data.join("sentinel");
    fs::create_dir(&sentinel).unwrap();
    fs::write(sentinel.join("keep"), b"untouched").unwrap();
    fs::remove_dir_all(worktree).unwrap();
    fs::remove_dir(&target).unwrap();
    symlink(&sentinel, &target).unwrap();
    let (output, part) = maintenance(&data);
    assert!(!output.status.success(), "{output:?}");
    assert_eq!(part["reason"], "cargo_target_prune_refused");
    assert_eq!(
        part["message"],
        "Cargo target maintenance refused / 已拒絕維護 Cargo 建置目錄"
    );
    assert!(fs::symlink_metadata(target).unwrap().is_symlink());
    assert_eq!(fs::read(sentinel.join("keep")).unwrap(), b"untouched");
}

#[test]
fn lnx_d57_target_prune_evicts_the_older_project_first() {
    let h = crate::harness::Prod::new_in(&on_disk_root());
    h.seed_project(PROJECT);
    h.seed_project(OTHER_PROJECT);
    large_limits(&h);
    let data = h.data_dir().canonicalize().unwrap();
    fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
    let (_, other_target) = cache_for(&data, OTHER_PROJECT, "hog");
    File::create(other_target.join("cache"))
        .unwrap()
        .set_len(25 * GIB)
        .unwrap();
    File::open(other_target.parent().unwrap())
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs(1))
        .unwrap();
    let (_, small) = cache(&data, "small");
    let (output, part) = maintenance(&data);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        part["cargoTargetsRemoved"],
        serde_json::json!([other_target.strip_prefix(&data).unwrap()]),
    );
    assert!(!other_target.exists());
    assert!(small.is_dir(), "the running task keeps its cache");
}

#[test]
fn lnx_d57_target_prune_survives_deep_scan() {
    let h = crate::harness::Prod::new_in(&on_disk_root());
    h.seed_project(PROJECT);
    let data = h.data_dir().canonicalize().unwrap();
    fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
    let (orphan_work, orphan_target) = cache(&data, "deep-orphan");
    deep_nest(&orphan_target, 130);
    let (_, live_target) = cache(&data, "deep-live");
    deep_nest(&live_target, 130);
    fs::remove_dir_all(orphan_work).unwrap();
    let (output, part) = maintenance(&data);
    assert!(output.status.success(), "{output:?}");
    let removed = part["cargoTargetsRemoved"].as_array().unwrap();
    assert_eq!(removed.len(), 2, "{part}");
    for target in [orphan_target, live_target] {
        assert!(removed.contains(&serde_json::json!(target.strip_prefix(&data).unwrap())));
        assert!(!target.exists(), "maintenance must clear a deep cache");
    }
}

#[test]
fn lnx_d57_target_generation_rotation_orphans_cache() {
    let h = crate::harness::Prod::new_in(&on_disk_root());
    h.seed_project(PROJECT);
    let data = h.data_dir().canonicalize().unwrap();
    fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
    let (worktree, first) = cache(&data, "rotating");
    fs::write(first.join("witness"), b"v1").unwrap();
    let again = cargo_targets::prepare(&data, PROJECT, &worktree).unwrap();
    assert_eq!(
        again.path(),
        first.as_path(),
        "a stable worktree keeps its cache"
    );
    drop(again);
    fs::remove_file(worktree.join(".wefton-target-generation")).unwrap();
    let second = cargo_targets::prepare(&data, PROJECT, &worktree).unwrap();
    assert_ne!(second.path(), first.as_path());
    assert!(!second.path().join("witness").exists());
    let second_path = second.path().to_path_buf();
    drop(second);
    let (output, part) = maintenance(&data);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        part["cargoTargetsRemoved"],
        serde_json::json!([first.strip_prefix(&data).unwrap()]),
    );
    assert!(!first.exists());
    assert!(second_path.is_dir());
}

fn large_limits(h: &crate::harness::Prod) {
    let data = h.data_dir().canonicalize().unwrap();
    let output = crate::harness::mcp_cmd::isolated_command(&data, &data)
        .args([
            "project",
            "limits",
            "set",
            "retention.build_cache_project_gb=24",
            "retention.build_cache_total_gb=24",
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

fn deep_nest(target: &Path, depth: u32) {
    let mut dir = target.to_path_buf();
    for level in 0..depth {
        dir = dir.join(format!("d{level}"));
        fs::create_dir(&dir).unwrap();
    }
    fs::write(dir.join("leaf"), b"deep").unwrap();
}

fn on_disk_root() -> PathBuf {
    let mut dir = std::env::current_exe().expect("test executable path");
    dir.pop();
    if dir.file_name() == Some(std::ffi::OsStr::new("deps")) {
        dir.pop();
        dir.pop();
    }
    let root = dir.join("d57");
    fs::create_dir_all(&root).unwrap();
    root.canonicalize().unwrap()
}

fn cache(data: &Path, label: &str) -> (PathBuf, PathBuf) {
    cache_for(data, PROJECT, label)
}

fn cache_for(data: &Path, project: &str, label: &str) -> (PathBuf, PathBuf) {
    let worktree = data.join("d57-worktrees").join(label);
    fs::create_dir_all(&worktree).unwrap();
    let target = cargo_targets::prepare(data, project, &worktree).unwrap();
    (worktree, target.path().to_path_buf())
}

fn maintenance(data: &Path) -> (Output, Value) {
    let output = crate::harness::mcp_cmd::isolated_command(data, data)
        .args([
            "maintenance",
            "--json",
            "--only",
            "worktrees",
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
        ])
        .output()
        .unwrap();
    let part = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|part| part["part"] == "worktrees")
        .unwrap_or_else(|| panic!("no worktrees part: {output:?}"));
    (output, part)
}

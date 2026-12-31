//! ACCEPTANCE: Linux sandbox_exposure: real bwrap probe verifying read-only access to.
//! live base + own overlay, denial of sibling space overlay & other repo index, denial of all
//! writes/renames/deletes, and zero -wal/-shm/-journal files).

#![cfg(target_os = "linux")]

use std::fs;
use std::path::Path;
use std::process::Command;

use wefton_code_index::bounds::IndexBounds;
use wefton_code_index::builder::{BaseBuildRequest, build_base_index};
use wefton_code_index::exclusions::ExclusionConfig;
use wefton_code_index::exposure::build_linux_code_index_mount;
use wefton_code_index::generations::RepoIndexPaths;
use wefton_code_index::incremental::{OverlayBuildRequest, build_space_overlay};
use wefton_code_index::structure::NoGrammarsExtractor;
use wefton_code_index::text_layer::Fts5TrigramBackend;
use wefton_isolation_backends::code_index_mount::{self, INDEX_MOUNT_DIR};

use crate::support::{ScratchDir, commit_all, git, init_git_repo, write_file};

#[test]
fn real_iso_sandbox_exposure_real_bwrap_proves_isolation_and_readonly_immutable_queries() {
    if !crate::bwrap_probe::available() {
        return;
    }
    let bwrap = Path::new("/usr/bin/bwrap");
    assert!(
        bwrap.is_file(),
        "/usr/bin/bwrap must exist on Linux test host"
    );

    let scratch = ScratchDir::new("ci06-bwrap");
    let data_dir = scratch.path.join("data");
    let workspace = scratch.path.join("work");
    fs::create_dir_all(&data_dir).unwrap();
    fs::create_dir_all(&workspace).unwrap();

    // Build repo-alpha with base + space-a overlay + space-b overlay.
    let repo_alpha = scratch.path.join("repo-alpha");
    init_git_repo(&repo_alpha);
    write_file(
        &repo_alpha,
        "src/base.rs",
        b"pub fn base_alpha_fn() -> u32 { 1 }\n",
    );
    let base_commit = commit_all(&repo_alpha, "alpha base");

    build_base_index(
        &BaseBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-alpha".into(),
            repo_root: repo_alpha.clone(),
            rev: base_commit.clone(),
            exclusions: ExclusionConfig::default(),
            published_at_ms: Some(10_000),
        },
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("build alpha base");

    // Branch space-a commit.
    git(&repo_alpha, &["checkout", "-b", "branch-a"]);
    write_file(
        &repo_alpha,
        "src/space_a.rs",
        b"pub fn space_a_only() -> u32 { 2 }\n",
    );
    let commit_a = commit_all(&repo_alpha, "space-a commit");

    // Branch space-b commit (sibling space that space-a MUST NOT read).
    git(&repo_alpha, &["checkout", "-b", "branch-b", &base_commit]);
    write_file(
        &repo_alpha,
        "src/space_b.rs",
        b"pub fn secret_space_b_only() -> u32 { 3 }\n",
    );
    let commit_b = commit_all(&repo_alpha, "space-b commit");

    let backend = Fts5TrigramBackend::default();
    let extractor = NoGrammarsExtractor;
    let ov_a = build_space_overlay(
        &OverlayBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-alpha".into(),
            space_id: "space-a".into(),
            repo_root: repo_alpha.clone(),
            space_rev: commit_a.clone(),
            exclusions: ExclusionConfig::default(),
            bounds: IndexBounds::default(),
            published_at_ms: Some(11_000),
        },
        &backend,
        &extractor,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("build space-a overlay");

    let ov_b = build_space_overlay(
        &OverlayBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-alpha".into(),
            space_id: "space-b".into(),
            repo_root: repo_alpha.clone(),
            space_rev: commit_b.clone(),
            exclusions: ExclusionConfig::default(),
            bounds: IndexBounds::default(),
            published_at_ms: Some(12_000),
        },
        &backend,
        &extractor,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("build space-b overlay");

    // Build unrelated repo-beta index (MUST NOT be readable from repo-alpha space).
    let repo_beta = scratch.path.join("repo-beta");
    init_git_repo(&repo_beta);
    write_file(
        &repo_beta,
        "src/beta.rs",
        b"pub fn secret_repo_beta() -> u32 { 9 }\n",
    );
    let beta_commit = commit_all(&repo_beta, "beta base");
    let beta_report = build_base_index(
        &BaseBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-beta".into(),
            repo_root: repo_beta.clone(),
            rev: beta_commit,
            exclusions: ExclusionConfig::default(),
            published_at_ms: Some(13_000),
        },
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("build beta base");

    // Build production CodeIndexMount for repo-alpha + space-a.
    let paths_alpha = RepoIndexPaths::new(&data_dir, "repo-alpha").unwrap();
    let mount = build_linux_code_index_mount(&paths_alpha, Some("space-a"))
        .expect("build code index mount");
    assert_eq!(mount.ro_binds().len(), 4);

    // Generate exact bwrap mount args through production `code_index_mount::append`.
    let mut bwrap_args: Vec<String> = vec![
        "--ro-bind".into(),
        "/usr".into(),
        "/usr".into(),
        "--ro-bind".into(),
        "/lib".into(),
        "/lib".into(),
        "--ro-bind".into(),
        "/bin".into(),
        "/bin".into(),
        "--proc".into(),
        "/proc".into(),
        "--dev".into(),
        "/dev".into(),
        "--tmpfs".into(),
        "/tmp".into(),
        "--bind".into(),
        workspace.to_string_lossy().into_owned(),
        "/work".into(),
        "--unshare-net".into(),
        "--die-with-parent".into(),
    ];
    if Path::new("/lib64").is_dir() {
        bwrap_args.extend(["--ro-bind".into(), "/lib64".into(), "/lib64".into()]);
    }
    code_index_mount::append(
        &mut bwrap_args,
        &mount,
        &workspace,
        Path::new("/work"),
        &data_dir,
        &[],
    )
    .expect("append verified code-index mount");

    // Verify symlink rejection guard: replacing base_pointer with a symlink MUST be refused.
    let mut bad_mount = mount.clone();
    let sym_path = paths_alpha.repo_dir.join("CURRENT-symlink");
    std::os::unix::fs::symlink(&mount.base_pointer, &sym_path).unwrap();
    bad_mount.base_pointer = sym_path.clone();
    let mut scratch_args = Vec::new();
    assert!(
        code_index_mount::append(
            &mut scratch_args,
            &bad_mount,
            &workspace,
            Path::new("/work"),
            &data_dir,
            &[],
        )
        .is_err(),
        "symlinked pointer must be rejected by code_index_mount::append"
    );
    fs::remove_file(&sym_path).unwrap();

    // Run real Python3 SQLite3 probe inside the live bubblewrap space!
    let probe_script = format!(
        r#"
import json, os, sqlite3, sys

idx_dir = {idx_dir:?}
entries = sorted(os.listdir(idx_dir))
assert "CURRENT" in entries, f"missing CURRENT: {{entries}}"
assert "CURRENT-space-a" in entries, f"missing CURRENT-space-a: {{entries}}"
assert "CURRENT-space-b" not in entries, f"sibling space leaked: {{entries}}"
assert {ov_b_name:?} not in entries, f"sibling db leaked: {{entries}}"

# (1) Open and query live base and own overlay read-only + immutable.
base_ptr = json.load(open(os.path.join(idx_dir, "CURRENT")))
base_db = os.path.join(idx_dir, base_ptr["filename"])
bconn = sqlite3.connect(f"file:{{base_db}}?mode=ro&immutable=1", uri=True)
base_paths = [r[0] for r in bconn.execute("SELECT path FROM files ORDER BY path")]
assert base_paths == ["src/base.rs"], f"unexpected base paths: {{base_paths}}"
bconn.close()

ov_ptr = json.load(open(os.path.join(idx_dir, "CURRENT-space-a")))
ov_db = os.path.join(idx_dir, ov_ptr["filename"])
oconn = sqlite3.connect(f"file:{{ov_db}}?mode=ro&immutable=1", uri=True)
ov_paths = [r[0] for r in oconn.execute("SELECT path FROM files ORDER BY path")]
assert ov_paths == ["src/space_a.rs"], f"unexpected overlay paths: {{ov_paths}}"
oconn.close()

# (2) Fail to open another space's overlay and another repository's index.
for forbidden in [
    os.path.join(idx_dir, {ov_b_name:?}),
    {ov_b_host:?},
    {beta_host:?},
]:
    try:
        open(forbidden, "rb")
        raise AssertionError(f"forbidden path was readable: {{forbidden}}")
    except OSError:
        pass

# (3) Fail to create, write, rename, or delete any file under /run/wefton-index.
try:
    open(os.path.join(idx_dir, "evil.tmp"), "wb")
    raise AssertionError("create under index mount succeeded!")
except OSError:
    pass

try:
    open(base_db, "ab")
    raise AssertionError("write to base db succeeded!")
except OSError:
    pass

try:
    os.rename(base_db, os.path.join(idx_dir, "renamed.db"))
    raise AssertionError("rename under index mount succeeded!")
except OSError:
    pass

try:
    os.unlink(base_db)
    raise AssertionError("delete under index mount succeeded!")
except OSError:
    pass

# (4) Zero -wal, -shm, or -journal sidecar files exist.
after = sorted(os.listdir(idx_dir))
assert not any(n.endswith(("-wal", "-shm", "-journal")) for n in after), f"sidecars: {{after}}"
print(json.dumps({{"ok": True, "entries": after, "base_paths": base_paths, "ov_paths": ov_paths}}))
"#,
        idx_dir = INDEX_MOUNT_DIR,
        ov_b_name = ov_b.pointer.filename,
        ov_b_host = ov_b.db_path.to_string_lossy(),
        beta_host = beta_report.db_path.to_string_lossy(),
    );

    bwrap_args.extend(["--".into(), "python3".into(), "-c".into(), probe_script]);
    let output = Command::new(bwrap)
        .args(&bwrap_args)
        .output()
        .expect("spawn bwrap probe");
    assert!(
        output.status.success(),
        "real bwrap CI-06 probe failed (exit={:?}):\nstdout={}\nstderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("\"ok\": true"),
        "unexpected probe output: {stdout}"
    );

    // Confirm on host as well that ZERO -wal/-shm/-journal files exist after sandbox queries.
    let host_entries: Vec<String> = fs::read_dir(&paths_alpha.repo_dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        !host_entries
            .iter()
            .any(|n| n.ends_with("-wal") || n.ends_with("-shm") || n.ends_with("-journal")),
        "host sidecars leaked: {host_entries:?}"
    );
    let _ = ov_a;
    eprintln!(
        "CI-06 Linux sandbox_exposure real bwrap probe: {}",
        stdout.trim()
    );
}

#[test]
fn exposure_refuses_swapped_db_meta_and_pointer_rollover_stale_plan() {
    let scratch = ScratchDir::new("ci06-rollover");
    let data_dir = scratch.path.join("data");
    let workspace = scratch.path.join("work");
    let repo_root = scratch.path.join("repo");
    fs::create_dir_all(&data_dir).unwrap();
    fs::create_dir_all(&workspace).unwrap();
    init_git_repo(&repo_root);

    write_file(&repo_root, "src/a.rs", b"pub fn alpha_v1() -> u32 { 1 }\n");
    let c1 = commit_all(&repo_root, "c1");
    build_base_index(
        &BaseBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-roll".into(),
            repo_root: repo_root.clone(),
            rev: c1,
            exclusions: ExclusionConfig::default(),
            published_at_ms: Some(10_000),
        },
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("build c1");

    // 1. Capture mount plan for generation A, then publish generation B (rolling `CURRENT` forward).
    //    Calling `code_index_mount::append` on the stale plan A MUST fail closed (`PermissionDenied`)!
    let paths = RepoIndexPaths::new(&data_dir, "repo-roll").unwrap();
    let stale_plan = build_linux_code_index_mount(&paths, None).expect("build mount plan A");

    write_file(&repo_root, "src/b.rs", b"pub fn beta_v2() -> u32 { 2 }\n");
    let c2 = commit_all(&repo_root, "c2");
    build_base_index(
        &BaseBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-roll".into(),
            repo_root: repo_root.clone(),
            rev: c2,
            exclusions: ExclusionConfig::default(),
            published_at_ms: Some(20_000),
        },
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("build c2");

    let mut argv = Vec::new();
    let rollover_res = code_index_mount::append(
        &mut argv,
        &stale_plan,
        &workspace,
        Path::new("/work"),
        &data_dir,
        &[],
    );
    assert!(
        rollover_res.is_err(),
        "stale mount plan after CURRENT rollover MUST be refused by code_index_mount::append"
    );

    // 2. Swapping the base DB file behind `CURRENT` with another repo's valid DB (different meta `repo_id`)
    //    MUST be refused by `build_linux_code_index_mount` (validates DB meta before building plan)!
    let other_built = build_base_index(
        &BaseBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-other".into(),
            repo_root: repo_root.clone(),
            rev: "HEAD".into(),
            exclusions: ExclusionConfig::default(),
            published_at_ms: Some(30_000),
        },
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("build other repo");
    let live_ptr =
        wefton_code_index::generations::GenerationPointer::read_file(&paths.base_pointer_path())
            .unwrap();
    let live_db = paths.repo_dir.join(&live_ptr.filename);
    fs::copy(&other_built.db_path, &live_db).unwrap();
    let swap_err = build_linux_code_index_mount(&paths, None)
        .expect_err("swapped base DB with wrong repo_id meta MUST be refused");
    assert_eq!(
        swap_err.details.get("reason").and_then(|v| match v {
            wefton_foundation::core_error::JsonValue::String(s) => Some(s.as_str()),
            _ => None,
        }),
        Some("index_repo_id_mismatch")
    );
}

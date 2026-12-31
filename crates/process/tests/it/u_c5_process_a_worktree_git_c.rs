#![cfg(unix)]

use std::path::Path;
use std::process::Command;
fn fixture(name: &str) -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix(&format!("wefton-git-c-{name}-"))
        .tempdir()
        .expect("create fixture")
}

fn git(repo: &Path, args: &[&str]) {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn p_exclude_nested_colon_directory_is_outside() {
    let guard = fixture("colonouter");
    let repo = guard.path().join("repo");
    std::fs::create_dir_all(&repo).expect("create outer");
    git(&repo, &["init"]);
    let exclude = repo.join(".git").join("info").join("exclude");
    let before = std::fs::read(&exclude).expect("read outer exclude");
    let inner = repo.join("a:b").join("plain");
    std::fs::create_dir_all(&inner).expect("create nested");
    assert_eq!(
        wefton_process::worktree_git::exclude_from_status(
            &inner,
            ".wefton-data/",
            &wefton_foundation::git_repo::GitRepo::wefton_made()
        ),
        wefton_execution_ports::process::StatusExcludeOutcome::Skipped {
            reason: wefton_execution_ports::process::StatusExcludeSkipReason::GitFailed
        }
    );
    assert_eq!(std::fs::read(&exclude).expect("read outer exclude"), before);
    assert!(!inner.join(".git").exists());
}

#[test]
fn p_exclude_nested_semicolon_directory_is_outside() {
    let guard = fixture("semicolonouter");
    let repo = guard.path().join("repo");
    std::fs::create_dir_all(&repo).expect("create outer");
    git(&repo, &["init"]);
    let exclude = repo.join(".git").join("info").join("exclude");
    let before = std::fs::read(&exclude).expect("read outer exclude");
    let inner = repo.join("a;b").join("plain");
    std::fs::create_dir_all(&inner).expect("create nested");
    assert_eq!(
        wefton_process::worktree_git::exclude_from_status(
            &inner,
            ".wefton-data/",
            &wefton_foundation::git_repo::GitRepo::wefton_made()
        ),
        wefton_execution_ports::process::StatusExcludeOutcome::Skipped {
            reason: wefton_execution_ports::process::StatusExcludeSkipReason::GitFailed
        }
    );
    assert_eq!(std::fs::read(&exclude).expect("read outer exclude"), before);
    assert!(!inner.join(".git").exists());
}

#[test]
fn p_exclude_colon_repo_root_still_applies() {
    let guard = fixture("colonroot");
    let repo = guard.path().join("a:b");
    std::fs::create_dir_all(&repo).expect("create repo");
    git(&repo, &["init"]);
    git(
        &repo,
        &[
            "-c",
            "user.name=fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "--allow-empty",
            "-m",
            "fixture",
        ],
    );
    assert_eq!(
        wefton_process::worktree_git::exclude_from_status(
            &repo,
            ".wefton-data/",
            &wefton_foundation::git_repo::GitRepo::wefton_made()
        ),
        wefton_execution_ports::process::StatusExcludeOutcome::Applied
    );
    assert_eq!(
        wefton_process::worktree_git::exclude_from_status(
            &repo,
            ".wefton-data/",
            &wefton_foundation::git_repo::GitRepo::wefton_made()
        ),
        wefton_execution_ports::process::StatusExcludeOutcome::AlreadyPresent
    );
}

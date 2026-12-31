#![allow(dead_code)]

use std::path::Path;

pub fn git(worktree: &Path, args: &[&str]) {
    let status = wefton_testkit::git::command()
        .args(args)
        .current_dir(worktree)
        .status()
        .expect("git command runs");
    assert!(status.success(), "git {args:?} in {}", worktree.display());
}

pub fn init_git_repo_with_commit(worktree: &Path) {
    if !worktree.join(".git").exists() {
        git(worktree, &["init", "-b", "main"]);
    }
    git(worktree, &["add", "-A"]);
    git(
        worktree,
        &[
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "user.name=test",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "fixture",
        ],
    );
}

pub fn worker_branch(project: &str, name: &str) -> String {
    wefton_projects::worktree_alloc::branch_name_for(Some(name), project).unwrap()
}

fn git_stdout(worktree: &Path, args: &[&str]) -> Vec<u8> {
    let output = wefton_testkit::git::command()
        .args(args)
        .current_dir(worktree)
        .output()
        .expect("git command runs");
    assert!(
        output.status.success(),
        "git {args:?} in {}: {}",
        worktree.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

pub fn worker_report(worktree: &Path, task: &str, summary: &str) -> String {
    if !git_stdout(worktree, &["status", "--porcelain=v1"]).is_empty() {
        init_git_repo_with_commit(worktree);
    }
    let tip = git_stdout(worktree, &["rev-parse", "--verify", "HEAD^{commit}"]);
    let tip = std::str::from_utf8(&tip).unwrap().trim();
    format!("{summary}\nTASK_REPORT {task}: done tip={tip}")
}

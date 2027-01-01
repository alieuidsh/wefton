trait SafeValue<T> {
    fn safe(self) -> T;
}

trait FailureSummary {
    fn summary(&self) -> String;
}

impl FailureSummary for WeftonError {
    fn summary(&self) -> String {
        format!("code {:?} reason {}", self.code, reason_of(self))
    }
}

impl FailureSummary for std::io::Error {
    fn summary(&self) -> String {
        format!(
            "io kind {:?} os error {:?}",
            self.kind(),
            self.raw_os_error()
        )
    }
}

impl<T, E: FailureSummary> SafeValue<T> for Result<T, E> {
    fn safe(self) -> T {
        match self {
            Ok(value) => value,
            Err(error) => panic!("fixture operation failed: {}", error.summary()),
        }
    }
}

impl<T> SafeValue<T> for Option<T> {
    fn safe(self) -> T {
        match self {
            Some(value) => value,
            None => panic!("fixture value missing"),
        }
    }
}

trait SafeError<E> {
    fn safe_err(self) -> E;
}

impl<T, E> SafeError<E> for Result<T, E> {
    fn safe_err(self) -> E {
        match self {
            Err(error) => error,
            Ok(_) => panic!("fixture unexpectedly succeeded"),
        }
    }
}

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_foundation::git_repo::GitRepo;
use wefton_process::worktree_git;

fn reason_of(error: &WeftonError) -> String {
    match error.details.get("reason") {
        Some(wefton_foundation::core_error::JsonValue::String(text)) => text.clone(),
        _ => String::new(),
    }
}

fn test_env(home: &Path) -> BTreeMap<String, String> {
    let mut env: BTreeMap<String, String> = std::env::vars_os()
        .filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?)))
        .filter(|(key, _)| {
            ![
                "GIT_DIR",
                "GIT_WORK_TREE",
                "GIT_COMMON_DIR",
                "GIT_INDEX_FILE",
                "GIT_TEMPLATE_DIR",
            ]
            .contains(&key.as_str())
        })
        .collect();
    env.insert(
        "GIT_CONFIG_GLOBAL".to_string(),
        if cfg!(windows) { "NUL" } else { "/dev/null" }.to_string(),
    );
    env.insert("HOME".to_string(), home.to_string_lossy().to_string());
    env.insert("GIT_CONFIG_NOSYSTEM".to_string(), "1".to_string());
    env.insert("GIT_AUTHOR_NAME".to_string(), "Test User".to_string());
    env.insert(
        "GIT_AUTHOR_EMAIL".to_string(),
        "test@example.com".to_string(),
    );
    env.insert("GIT_COMMITTER_NAME".to_string(), "Test User".to_string());
    env.insert(
        "GIT_COMMITTER_EMAIL".to_string(),
        "test@example.com".to_string(),
    );
    env
}

struct TempGuard {
    base: PathBuf,
}

impl TempGuard {
    fn fresh(name: &str) -> Self {
        let base = tempfile::Builder::new()
            .prefix(&format!("wefton-c5-wtgit-{name}-"))
            .tempdir()
            .safe()
            .keep();
        Self { base }
    }
}

impl Drop for TempGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

fn fresh() -> GitRepo {
    GitRepo::wefton_made()
}

/// The verified folder a project row would hold for `common`, as the person's
/// open stored it.
fn verified_folder(common: &Path) -> wefton_foundation::git_repo::VerifiedGitFolder {
    use wefton_foundation::git_repo::VerifiedGitFolder;
    let common = common.canonicalize().safe();
    let (dev, ino) = VerifiedGitFolder::file_id(&common).safe();
    VerifiedGitFolder::new(common, dev, ino)
}

fn run_git_ok(
    repo: &Path,
    args: &[&str],
    env: &BTreeMap<String, String>,
    input: Option<&[u8]>,
) -> Vec<u8> {
    let owned: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    worktree_git::run_git(repo, &owned, env, input, &fresh()).safe()
}

/// A repository setting for the fixture, written by plain host git:
/// confined git keeps the instruction entries read-only, so a setting
/// is fixture setup, never a step under test.
fn direct_config(repo: &Path, key: &str, value: &str, env: &BTreeMap<String, String>) {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["config", key, value])
        .env_clear()
        .envs(env.iter())
        .output()
        .safe();
    assert!(
        out.status.success(),
        "fixture config {key} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn init_repo(repo: &Path, env: &BTreeMap<String, String>) {
    std::fs::create_dir_all(repo).safe();
    let args = vec!["init".to_string(), "-b".to_string(), "main".to_string()];
    worktree_git::run_git(repo, &args, env, None, &fresh()).safe();
}

fn commit_readme(repo: &Path, env: &BTreeMap<String, String>, content: &str) {
    std::fs::write(repo.join("README.md"), content).safe();
    run_git_ok(repo, &["add", "README.md"], env, None);
    run_git_ok(repo, &["commit", "-m", "init"], env, None);
}

fn make_repo(name: &str) -> (TempGuard, PathBuf, BTreeMap<String, String>) {
    let guard = TempGuard::fresh(name);
    let home = guard.base.join("home");
    std::fs::create_dir_all(&home).safe();
    let env = test_env(&home);
    let repo = guard.base.join("repo");
    init_repo(&repo, &env);
    commit_readme(&repo, &env, "hello\n");
    (guard, repo, env)
}

fn current_branch(repo: &Path, env: &BTreeMap<String, String>) -> String {
    let out = run_git_ok(repo, &["branch", "--show-current"], env, None);
    String::from_utf8_lossy(&out).trim().to_string()
}

fn create_feature_worktree(
    repo: &Path,
    base: &Path,
    branch: &str,
) -> worktree_git::CreatedWorktree {
    let request = worktree_git::CreateWorktreeRequest {
        repo_path: repo.to_path_buf(),
        worktree_path: base.join("wt"),
        branch: branch.to_string(),
        base_ref: "HEAD".to_string(),
    };
    worktree_git::create_worktree(&request, &fresh()).safe()
}

#[test]
fn p_git_timeout_is_60_seconds() {
    assert!(
        worktree_git::git_timeout() == std::time::Duration::from_secs(60),
        "values differ"
    );
}

#[test]
fn p_git_status_probe_timeout_is_10_seconds() {
    assert!(
        worktree_git::git_status_probe_timeout() == std::time::Duration::from_secs(10),
        "values differ"
    );
}

#[test]
fn p_git_run_git_passes_stdin_input() {
    let (_guard, repo, env) = make_repo("stdin");
    let args = vec!["stripspace".to_string()];
    let out = worktree_git::run_git(&repo, &args, &env, Some(b"x  \n\n\ny\n"), &fresh()).safe();
    assert!(out == b"x\n\ny\n".to_vec(), "stdin output differs");
}

#[test]
fn p_git_run_git_failure_is_io_error_with_a_reason() {
    let (_guard, repo, env) = make_repo("runfail");
    let args = vec![
        "rev-parse".to_string(),
        "--verify".to_string(),
        "no-such-ref".to_string(),
    ];
    let error = worktree_git::run_git(&repo, &args, &env, None, &fresh()).safe_err();
    assert!(
        error.code == ErrorCode::IoError,
        "code {:?} reason {}",
        error.code,
        reason_of(&error)
    );
    let reason = reason_of(&error);
    assert!(!reason.is_empty());
    assert!(reason.chars().count() <= 500);
}

#[test]
fn p_git_changed_files_never_runs_the_fsmonitor_hook() {
    let (_guard, repo, env) = make_repo("fsmonitor");
    std::fs::write(repo.join("README.md"), "modified\n").safe();
    let marker = repo.join("fsmonitor.marker");
    let hook = _guard.base.join("hook.sh");
    std::fs::write(
        &hook,
        format!("#!/bin/sh\necho hooked >> '{}'\n", marker.to_string_lossy()),
    )
    .safe();
    let chmod = std::process::Command::new("chmod")
        .arg("+x")
        .arg(&hook)
        .status();
    let _ = chmod;
    direct_config(&repo, "core.fsmonitor", &hook.to_string_lossy(), &env);
    let plain = std::process::Command::new("git")
        .arg("-C")
        .arg(&repo)
        .args(["diff", "--name-only", "HEAD", "--"])
        .env_clear()
        .envs(env.iter())
        .output()
        .safe();
    let _ = plain;
    if !marker.exists() {
        eprintln!("SKIP: host Git did not invoke the control hook");
        return;
    }
    std::fs::remove_file(&marker).safe();
    let changed = worktree_git::changed_files(&repo, "HEAD", &fresh()).safe();
    assert!(changed == vec!["README.md".to_string()], "values differ");
    assert!(!marker.exists());
}

#[test]
// gitrepo-reviewed: p_git_changed_files_lists_tracked_and_untracked_sorted
fn p_git_changed_files_lists_tracked_and_untracked_sorted() {
    let (_guard, repo, _env) = make_repo("tracked");
    let created = create_feature_worktree(&repo, &_guard.base, "feature/test-1");
    std::fs::write(created.worktree_path.join("README.md"), "changed\n").safe();
    let src = created.worktree_path.join("src");
    std::fs::create_dir_all(&src).safe();
    std::fs::write(src.join("new-file.js"), "new\n").safe();
    // The seat's worktree verifies against the project's known git folder.
    let stored = verified_folder(&repo.join(".git"));
    let whose = GitRepo::seat_record(&created.worktree_path, &stored);
    let changed = worktree_git::changed_files(&created.worktree_path, "HEAD", &whose).safe();
    assert!(
        changed == vec!["README.md".to_string(), "src/new-file.js".to_string()],
        "values differ"
    );
}

#[test]
fn p_git_create_worktree_makes_the_branch_and_checkout() {
    let (_guard, repo, _env) = make_repo("create");
    let request = worktree_git::CreateWorktreeRequest {
        repo_path: repo.clone(),
        worktree_path: _guard.base.join("wt"),
        branch: "feature/test-1".to_string(),
        base_ref: "HEAD".to_string(),
    };
    let created = worktree_git::create_worktree(&request, &fresh()).safe();
    assert!(created.branch == "feature/test-1", "values differ");
    assert!(created.repo_path == request.repo_path, "values differ");
    assert!(
        created.worktree_path == request.worktree_path,
        "values differ"
    );
    assert!(created.worktree_path.join("README.md").exists());
}

#[test]
fn p_git_create_worktree_existing_path_is_conflict() {
    let (_guard, repo, _env) = make_repo("conflict");
    let first = worktree_git::CreateWorktreeRequest {
        repo_path: repo.clone(),
        worktree_path: _guard.base.join("wt"),
        branch: "feature/test-1".to_string(),
        base_ref: "HEAD".to_string(),
    };
    let created = worktree_git::create_worktree(&first, &fresh()).safe();
    assert!(created.branch == "feature/test-1", "values differ");
    let second = worktree_git::CreateWorktreeRequest {
        repo_path: repo.clone(),
        worktree_path: _guard.base.join("wt"),
        branch: "feature/test-2".to_string(),
        base_ref: "HEAD".to_string(),
    };
    let error = worktree_git::create_worktree(&second, &fresh()).safe_err();
    assert!(
        error.code == ErrorCode::Conflict,
        "code {:?} reason {}",
        error.code,
        reason_of(&error)
    );
}

#[test]
fn p_git_create_worktree_invalid_branch_is_invalid_input() {
    let (_guard, repo, _env) = make_repo("badbranch");
    let target = _guard.base.join("wt");
    let request = worktree_git::CreateWorktreeRequest {
        repo_path: repo.clone(),
        worktree_path: target.clone(),
        branch: "bad branch;rm".to_string(),
        base_ref: "HEAD".to_string(),
    };
    let error = worktree_git::create_worktree(&request, &fresh()).safe_err();
    assert!(
        error.code == ErrorCode::InvalidInput,
        "code {:?} reason {}",
        error.code,
        reason_of(&error)
    );
    assert!(!target.exists());
}

#[test]
fn p_git_remove_worktree_leaves_the_repository_intact() {
    let (_guard, repo, env) = make_repo("remove");
    let created = create_feature_worktree(&repo, &_guard.base, "feature/test-1");
    let removed = worktree_git::remove_worktree(&repo, &created.worktree_path, &fresh()).safe();
    assert!(removed.repo_path == created.repo_path, "values differ");
    assert!(
        removed.worktree_path == created.worktree_path,
        "values differ"
    );
    assert!(!created.worktree_path.exists());
    assert!(repo.join("README.md").exists());
    let out = run_git_ok(&repo, &["rev-parse", "--is-inside-work-tree"], &env, None);
    assert!(
        String::from_utf8_lossy(&out).trim() == "true",
        "git result differs"
    );
}

#[test]
fn p_git_remove_worktree_refuses_the_repository_itself() {
    let (_guard, repo, _env) = make_repo("removeself");
    let error = worktree_git::remove_worktree(&repo, &repo, &fresh()).safe_err();
    assert!(
        error.code == ErrorCode::InvalidInput,
        "code {:?} reason {}",
        error.code,
        reason_of(&error)
    );
    assert!(repo.join("README.md").exists());
}

#[test]
fn p_git_remove_worktree_refuses_a_parent_of_the_repository() {
    let (_guard, repo, _env) = make_repo("removeparent");
    let parent = repo.parent().safe().to_path_buf();
    let error = worktree_git::remove_worktree(&repo, &parent, &fresh()).safe_err();
    assert!(
        error.code == ErrorCode::InvalidInput,
        "code {:?} reason {}",
        error.code,
        reason_of(&error)
    );
    assert!(repo.join("README.md").exists());
}

#[test]
fn p_git_remove_worktree_refuses_a_foreign_worktree() {
    let (_guard_a, repo_a, _env_a) = make_repo("foreigna");
    let (_guard_b, repo_b, env_b) = make_repo("foreignb");
    let created = create_feature_worktree(&repo_b, &_guard_b.base, "feature/test-1");
    let error = worktree_git::remove_worktree(&repo_a, &created.worktree_path, &fresh()).safe_err();
    assert!(
        error.code == ErrorCode::InvalidInput,
        "code {:?} reason {}",
        error.code,
        reason_of(&error)
    );
    assert!(created.worktree_path.join("README.md").exists());
    let out = run_git_ok(&repo_b, &["worktree", "list", "--porcelain"], &env_b, None);
    let text = String::from_utf8_lossy(&out).to_string();

    let listed = text.replace(std::path::MAIN_SEPARATOR, "/");
    let expected = created
        .worktree_path
        .to_string_lossy()
        .replace(std::path::MAIN_SEPARATOR, "/");
    assert!(
        listed.contains(&expected),
        "foreign worktree no longer listed"
    );
}

#[test]
fn p_git_remove_worktree_refuses_a_plain_directory() {
    let (_guard, repo, _env) = make_repo("plaindir");
    let plain = _guard.base.join("plain");
    std::fs::create_dir_all(&plain).safe();
    std::fs::write(plain.join("keep.txt"), "keep\n").safe();
    let error = worktree_git::remove_worktree(&repo, &plain, &fresh()).safe_err();
    assert!(
        error.code == ErrorCode::InvalidInput,
        "code {:?} reason {}",
        error.code,
        reason_of(&error)
    );
    assert!(plain.join("keep.txt").exists());
}

#[test]
fn p_git_delete_branch_removes_a_created_branch() {
    let (_guard, repo, env) = make_repo("delbranch");
    let created = create_feature_worktree(&repo, &_guard.base, "feature/test-1");
    worktree_git::remove_worktree(&repo, &created.worktree_path, &fresh()).safe();
    worktree_git::delete_branch(&repo, "feature/test-1", &fresh()).safe();
    let out = run_git_ok(&repo, &["branch", "--list", "feature/test-1"], &env, None);
    assert!(
        String::from_utf8_lossy(&out).trim().is_empty(),
        "branch still listed"
    );
}

#[test]
fn p_git_delete_branch_refuses_the_checked_out_branch() {
    let (_guard, repo, env) = make_repo("delcurrent");
    let current = current_branch(&repo, &env);
    assert!(!current.is_empty());
    let error = worktree_git::delete_branch(&repo, &current, &fresh()).safe_err();
    assert!(
        error.code == ErrorCode::IoError,
        "code {:?} reason {}",
        error.code,
        reason_of(&error)
    );
    let out = run_git_ok(&repo, &["branch", "--list", &current], &env, None);
    assert!(String::from_utf8_lossy(&out).contains(&current));
}

#[test]
fn p_paths_same_path_folds_case_on_win32() {
    assert!(worktree_git::same_path(
        Path::new("/Work/Repo"),
        Path::new("/work/repo"),
        "win32"
    ));
}

#[test]
fn p_paths_same_path_folds_case_on_darwin() {
    assert!(worktree_git::same_path(
        Path::new("/Work/Repo"),
        Path::new("/work/repo"),
        "darwin"
    ));
}

#[test]
fn p_paths_same_path_is_exact_on_linux() {
    assert!(!worktree_git::same_path(
        Path::new("/Work/Repo"),
        Path::new("/work/repo"),
        "linux"
    ));
    assert!(worktree_git::same_path(
        Path::new("/work/repo"),
        Path::new("/work/repo"),
        "linux"
    ));
}

#[test]
fn p_paths_is_ancestor_true_for_the_parent_chain() {
    assert!(worktree_git::is_ancestor(
        Path::new("/a/b"),
        Path::new("/a/b/c/d"),
        "linux"
    ));
}

#[test]
fn p_paths_is_ancestor_false_for_siblings() {
    assert!(!worktree_git::is_ancestor(
        Path::new("/a/b"),
        Path::new("/a/x/c"),
        "linux"
    ));
}

#[test]
fn p_paths_is_ancestor_false_for_a_name_prefix_sibling() {
    assert!(!worktree_git::is_ancestor(
        Path::new("/a/b"),
        Path::new("/a/bc/d"),
        "linux"
    ));
}

#[test]
fn p_paths_is_ancestor_folds_case_on_win32() {
    assert!(worktree_git::is_ancestor(
        Path::new("C:\\Repo"),
        Path::new("c:\\repo\\sub"),
        "win32"
    ));
}

#[test]
fn crprocess_07_git_dir() {
    if let Some(repo_a) = std::env::var_os("CRPROCESS_07_GIT_DIR_A") {
        let repo_a = PathBuf::from(repo_a);
        let b_link = PathBuf::from(std::env::var_os("CRPROCESS_07_GIT_DIR_B_LINK").safe());
        let a_link = PathBuf::from(std::env::var_os("CRPROCESS_07_GIT_DIR_A_LINK").safe());
        let bad_rm = worktree_git::remove_worktree(&repo_a, &b_link, &fresh());
        assert!(
            matches!(bad_rm, Err(ref e) if e.code == ErrorCode::InvalidInput),
            "expected foreign worktree refusal, got {bad_rm:?}"
        );
        let bad_del = worktree_git::delete_branch(&repo_a, "only-in-b", &fresh());
        assert!(bad_del.is_err(), "expected branch-in-B refusal, got Ok");
        worktree_git::remove_worktree(&repo_a, &a_link, &fresh()).safe();
        worktree_git::delete_branch(&repo_a, "only-in-a", &fresh()).safe();
        return;
    }
    for redirect in [true, false] {
        let (_guard_a, repo_a, env_a) = make_repo(if redirect { "d25a" } else { "d25ac" });
        let (_guard_b, repo_b, env_b) = make_repo(if redirect { "d25b" } else { "d25bc" });
        let a_link = create_feature_worktree(&repo_a, &_guard_a.base, "only-in-a");
        let b_link = create_feature_worktree(&repo_b, &_guard_b.base, "only-in-b");
        std::fs::write(b_link.worktree_path.join("keep"), b"dirty-b").safe();
        let mut cmd = std::process::Command::new(std::env::current_exe().safe());
        cmd.args([
            "--exact",
            "u_c5_process_a_worktree_git::crprocess_07_git_dir",
        ])
        .env("CRPROCESS_07_GIT_DIR_A", &repo_a)
        .env("CRPROCESS_07_GIT_DIR_A_LINK", &a_link.worktree_path)
        .env("CRPROCESS_07_GIT_DIR_B_LINK", &b_link.worktree_path);
        if redirect {
            cmd.env("GIT_DIR", repo_b.join(".git"));
        } else {
            cmd.env_remove("GIT_DIR");
        }
        let output = cmd.output().safe();
        assert_eq!(
            std::fs::read(b_link.worktree_path.join("keep"))
                .ok()
                .as_deref(),
            Some(b"dirty-b".as_slice()),
            "repo B dirty worktree was damaged (redirect={redirect})"
        );
        let b_ref = run_git_ok(
            &repo_b,
            &["show-ref", "--verify", "refs/heads/only-in-b"],
            &env_b,
            None,
        );
        assert!(!b_ref.is_empty(), "repo B branch disappeared");
        assert!(
            output.status.success(),
            "helper failed (redirect={redirect}): {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!a_link.worktree_path.exists());
        let a_ref = run_git_ok(&repo_a, &["branch", "--list", "only-in-a"], &env_a, None);
        assert!(String::from_utf8_lossy(&a_ref).trim().is_empty());
    }
}

#[cfg(target_os = "linux")]
#[test]
fn crprocess_07_symlink_parent() {
    let (guard, repo, env) = make_repo("d26");
    let root = &guard.base;
    std::fs::create_dir_all(root.join("other/sub")).safe();
    std::os::unix::fs::symlink("other/sub", root.join("link")).safe();
    let wt_root = root.join("wt");
    let wt_other = root.join("other/wt");
    // Both targets exist empty first, so the confined `worktree add` binds
    // them in and populates them on the host.
    std::fs::create_dir(&wt_root).safe();
    std::fs::create_dir(&wt_other).safe();
    run_git_ok(
        &repo,
        &["worktree", "add", "--detach", wt_root.to_str().safe()],
        &env,
        None,
    );
    run_git_ok(
        &repo,
        &["worktree", "add", "--detach", wt_other.to_str().safe()],
        &env,
        None,
    );
    std::fs::write(wt_root.join("keep"), b"keep-root").safe();
    std::fs::write(wt_other.join("keep"), b"keep-other").safe();
    let arg = root.join("link/../wt");
    let actual = arg.canonicalize().safe();
    assert_eq!(actual, wt_other.canonicalize().safe());
    let removed = worktree_git::remove_worktree(&repo, &arg, &fresh());
    assert_eq!(
        std::fs::read(wt_root.join("keep")).ok().as_deref(),
        Some(b"keep-root".as_slice()),
        "root/wt must survive symlink/../ traversal"
    );
    let listed = String::from_utf8_lossy(&run_git_ok(
        &repo,
        &["worktree", "list", "--porcelain"],
        &env,
        None,
    ))
    .into_owned();
    assert!(listed.contains(wt_root.canonicalize().safe().to_str().safe()));
    if let Ok(result) = removed {
        assert_eq!(result.worktree_path, actual);
        assert!(!actual.exists());
    }
}

#[cfg(target_os = "linux")]
#[test]
fn crprocess_07_raw_paths() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let (guard, repo, env) = make_repo("d27");
    let fffd_wt = guard.base.join("wt\u{FFFD}");
    // The target exists empty first, so the confined `worktree add` binds
    // it in and populates it on the host.
    std::fs::create_dir(&fffd_wt).safe();
    run_git_ok(
        &repo,
        &["worktree", "add", "--detach", fffd_wt.to_str().safe()],
        &env,
        None,
    );
    std::fs::write(fffd_wt.join("keep"), b"dirty-fffd").safe();
    let bad_path = guard.base.join(OsStr::from_bytes(b"wt\xff"));
    let removed = worktree_git::remove_worktree(&repo, &bad_path, &fresh());
    assert!(
        removed.is_err(),
        "lossy raw-byte path must be refused: {removed:?}"
    );
    assert_eq!(
        std::fs::read(fffd_wt.join("keep")).ok().as_deref(),
        Some(b"dirty-fffd".as_slice()),
        "literal U+FFFD worktree must survive raw-byte removal attempt"
    );
    for name in [b"raw\xff".as_slice(), b"raw\xfe".as_slice()] {
        std::fs::write(repo.join(OsStr::from_bytes(name)), b"x").safe();
    }
    let changed = worktree_git::changed_files(&repo, "HEAD", &fresh());
    assert!(
        changed.is_err(),
        "distinct non-UTF-8 filenames must not collapse lossily: {changed:?}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn crprocess_07_exclude_link() {
    use wefton_execution_ports::process::StatusExcludeOutcome;
    let (guard, repo, _env) = make_repo("d28");
    let info = repo.join(".git/info");
    let outside = guard.base.join("outside");
    std::fs::create_dir(&outside).safe();
    let sentinel = outside.join("exclude");
    std::fs::write(&sentinel, b"before").safe();
    std::fs::remove_dir_all(&info).safe();
    for leaf in [true, false] {
        if leaf {
            std::fs::create_dir(&info).safe();
            std::os::unix::fs::symlink(&sentinel, info.join("exclude")).safe();
        } else {
            std::fs::remove_dir_all(&info).safe();
            std::os::unix::fs::symlink(&outside, &info).safe();
        }
        let outcome = worktree_git::exclude_from_status(&repo, ".linked-entry/", &fresh());
        assert_eq!(std::fs::read(&sentinel).safe(), b"before");
        assert!(
            matches!(outcome, StatusExcludeOutcome::Skipped { .. }),
            "symlinked exclude (leaf={leaf}) must skip, got {outcome:?}"
        );
    }
    std::fs::remove_file(&info).safe();
    std::fs::create_dir(&info).safe();
    std::fs::write(info.join("exclude"), b"# regular\n").safe();
    assert_eq!(
        worktree_git::exclude_from_status(&repo, ".regular-entry/", &fresh()),
        StatusExcludeOutcome::Applied
    );
    assert_eq!(
        worktree_git::exclude_from_status(&repo, ".regular-entry/", &fresh()),
        StatusExcludeOutcome::AlreadyPresent
    );
}

#[cfg(target_os = "linux")]
#[test]
fn crprocess_07_exclude_type() {
    use std::time::{Duration, Instant};
    use wefton_execution_ports::process::StatusExcludeOutcome;
    if let Some(repo) = std::env::var_os("CRPROCESS_07_FIFO_REPO") {
        let outcome = worktree_git::exclude_from_status(Path::new(&repo), ".fifo-entry/", &fresh());
        assert!(
            matches!(outcome, StatusExcludeOutcome::Skipped { .. }),
            "FIFO exclude must skip, got {outcome:?}"
        );
        return;
    }
    let (_guard, repo, _env) = make_repo("d32");
    let exclude = repo.join(".git/info/exclude");
    let _ = std::fs::remove_file(&exclude);
    let mkfifo = std::process::Command::new("mkfifo")
        .arg(&exclude)
        .status()
        .safe();
    assert!(mkfifo.success(), "mkfifo failed");
    let mut child = wefton_process::test_guard::ChildGuard::spawn(
        std::process::Command::new(std::env::current_exe().safe())
            .args([
                "--exact",
                "u_c5_process_a_worktree_git::crprocess_07_exclude_type",
            ])
            .env("CRPROCESS_07_FIFO_REPO", &repo),
    )
    .safe();
    let deadline = Instant::now() + Duration::from_secs(60);
    let status = loop {
        if let Some(status) = child.try_wait().safe() {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "exclude_from_status hung on FIFO"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(status.success(), "FIFO helper failed: {status:?}");

    std::fs::remove_file(&exclude).safe();
    let oversized = vec![b'#'; 2 * 1024 * 1024];
    std::fs::write(&exclude, &oversized).safe();
    let outcome = worktree_git::exclude_from_status(&repo, ".big-entry/", &fresh());
    assert!(
        matches!(outcome, StatusExcludeOutcome::Skipped { .. }),
        "oversized regular exclude file must skip, got {outcome:?}"
    );
    assert_eq!(
        std::fs::metadata(&exclude).safe().len(),
        oversized.len() as u64
    );
}

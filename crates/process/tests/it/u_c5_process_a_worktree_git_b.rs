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
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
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
#[cfg(target_os = "linux")]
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

fn normalize_ok(file: &str, platform: &str) -> String {
    worktree_git::normalize_relative_path(file, platform).safe()
}

fn normalize_err(file: &str, platform: &str) -> WeftonError {
    worktree_git::normalize_relative_path(file, platform).safe_err()
}

#[test]
fn p_paths_normalize_drops_dot_and_double_slash() {
    assert!(normalize_ok("./b.js", "linux") == "b.js", "values differ");
    assert!(
        normalize_ok("src//x/./y.js", "linux") == "src/x/y.js",
        "values differ"
    );
}

#[test]
fn p_paths_normalize_resolves_an_inner_dot_dot() {
    assert!(
        normalize_ok("src/../b.js", "linux") == "b.js",
        "values differ"
    );
}

#[test]
fn p_paths_normalize_refuses_an_escaping_path() {
    let first = normalize_err("../outside.js", "linux");
    assert!(first.code == ErrorCode::InvalidInput, "values differ");
    assert!(reason_of(&first) == "path_escapes_repo", "values differ");
    let second = normalize_err("a/../../outside.js", "linux");
    assert!(second.code == ErrorCode::InvalidInput, "values differ");
    assert!(reason_of(&second) == "path_escapes_repo", "values differ");
}

#[test]
fn p_paths_normalize_refuses_a_posix_absolute_path() {
    let error = normalize_err("/etc/passwd", "linux");
    assert!(
        error.code == ErrorCode::InvalidInput,
        "code {:?} reason {}",
        error.code,
        reason_of(&error)
    );
    assert!(reason_of(&error) == "absolute_path", "values differ");
}

#[test]
fn p_paths_normalize_refuses_a_drive_absolute_path() {
    let error = normalize_err("C:\\x.js", "win32");
    assert!(
        error.code == ErrorCode::InvalidInput,
        "code {:?} reason {}",
        error.code,
        reason_of(&error)
    );
    assert!(reason_of(&error) == "absolute_path", "values differ");
}

#[test]
fn p_paths_normalize_backslash_is_a_separator_on_win32() {
    assert!(
        normalize_ok("src\\x.js", "win32") == "src/x.js",
        "values differ"
    );
}

#[test]
fn p_paths_normalize_backslash_is_a_name_character_on_linux() {
    assert!(normalize_ok("a\\b", "linux") == "a\\b", "values differ");
}

#[test]
fn p_paths_normalize_empty_result_is_refused() {
    let error = normalize_err(".", "linux");
    assert!(
        error.code == ErrorCode::InvalidInput,
        "code {:?} reason {}",
        error.code,
        reason_of(&error)
    );
    assert!(reason_of(&error) == "empty_path", "values differ");
}

fn string_list(values: &[&str]) -> Vec<String> {
    values.iter().map(|s| s.to_string()).collect()
}

fn overlap_ok(a: &[&str], b: &[&str], platform: &str) -> Vec<String> {
    worktree_git::detect_overlap(&string_list(a), &string_list(b), platform).safe()
}

fn overlap_err(a: &[&str], b: &[&str], platform: &str) -> WeftonError {
    worktree_git::detect_overlap(&string_list(a), &string_list(b), platform).safe_err()
}

#[test]
fn p_paths_overlap_reports_shared_paths() {
    assert!(
        overlap_ok(
            &["README.md", "src/new-file.js"],
            &["src/new-file.js", "other.txt"],
            "linux",
        ) == string_list(&["src/new-file.js"]),
        "values differ"
    );
}

#[test]
fn p_paths_overlap_of_disjoint_lists_is_empty() {
    assert!(
        overlap_ok(&["a.js"], &["b.js"], "linux") == Vec::<String>::new(),
        "values differ"
    );
}

#[test]
fn p_paths_overlap_win32_backslash_matches_slash() {
    assert!(
        overlap_ok(&["src\\x.js"], &["src/x.js"], "win32") == string_list(&["src/x.js"]),
        "values differ"
    );
}

#[test]
fn p_paths_overlap_linux_backslash_is_not_a_separator() {
    assert!(
        overlap_ok(&["a\\b"], &["a/b"], "linux") == Vec::<String>::new(),
        "values differ"
    );
}

#[test]
fn p_paths_overlap_win32_is_case_insensitive() {
    assert!(
        overlap_ok(&["Src/A.js"], &["src/a.js"], "win32") == string_list(&["Src/A.js"]),
        "values differ"
    );
}

#[test]
fn p_paths_overlap_darwin_is_case_insensitive() {
    assert!(
        overlap_ok(&["Src/A.js"], &["src/a.js"], "darwin") == string_list(&["Src/A.js"]),
        "values differ"
    );
}

#[test]
fn p_paths_overlap_linux_is_case_sensitive() {
    assert!(
        overlap_ok(&["Src/A.js"], &["src/a.js"], "linux") == Vec::<String>::new(),
        "values differ"
    );
}

#[test]
fn p_paths_overlap_ignores_dot_segments_and_double_slashes() {
    assert!(
        overlap_ok(&["./b.js"], &["b.js"], "linux") == string_list(&["b.js"]),
        "values differ"
    );
    assert!(
        overlap_ok(&["src//x/./y.js"], &["src/x/y.js"], "linux",) == string_list(&["src/x/y.js"]),
        "values differ"
    );
}

#[test]
fn p_paths_overlap_resolves_dot_dot_inside_the_repository() {
    assert!(
        overlap_ok(&["src/../b.js"], &["b.js"], "linux") == string_list(&["b.js"]),
        "values differ"
    );
}

#[test]
fn p_paths_overlap_refuses_an_escaping_path() {
    let first = overlap_err(&["../outside.js"], &["b.js"], "linux");
    assert!(first.code == ErrorCode::InvalidInput, "values differ");
    assert!(reason_of(&first) == "path_escapes_repo", "values differ");
    let second = overlap_err(&["a/../../outside.js"], &["b.js"], "linux");
    assert!(second.code == ErrorCode::InvalidInput, "values differ");
    assert!(reason_of(&second) == "path_escapes_repo", "values differ");
}

#[test]
fn p_paths_overlap_refuses_absolute_paths() {
    let first = overlap_err(&["/etc/passwd"], &[], "linux");
    assert!(first.code == ErrorCode::InvalidInput, "values differ");
    assert!(reason_of(&first) == "absolute_path", "values differ");
    let second = overlap_err(&["C:\\x.js"], &[], "win32");
    assert!(second.code == ErrorCode::InvalidInput, "values differ");
    assert!(reason_of(&second) == "absolute_path", "values differ");
}

#[test]
fn p_exclude_appends_the_entry_exactly_once() {
    let (_guard, repo, _env) = make_repo("exclude");
    assert_eq!(
        worktree_git::exclude_from_status(&repo, ".wefton-data/", &fresh()),
        wefton_execution_ports::process::StatusExcludeOutcome::Applied
    );
    assert_eq!(
        worktree_git::exclude_from_status(&repo, ".wefton-data/", &fresh()),
        wefton_execution_ports::process::StatusExcludeOutcome::AlreadyPresent
    );
    let exclude = repo.join(".git").join("info").join("exclude");
    let text = std::fs::read_to_string(&exclude).safe();
    let matches = text
        .split(['\r', '\n'])
        .filter(|line| line.trim() == ".wefton-data/")
        .count();
    assert!(matches == 1, "values differ");
}

#[test]
fn p_exclude_outside_a_repository_writes_nothing() {
    let guard = TempGuard::fresh("outside");
    let plain = guard.base.join("plain");
    std::fs::create_dir_all(&plain).safe();
    assert_eq!(
        worktree_git::exclude_from_status(&plain, ".wefton-data/", &fresh()),
        wefton_execution_ports::process::StatusExcludeOutcome::Skipped {
            reason: wefton_execution_ports::process::StatusExcludeSkipReason::GitFailed
        }
    );
    assert!(!plain.join(".git").exists());
    assert!(!plain.join("info").join("exclude").exists());
}

#[test]
fn p_exclude_nested_directory_is_outside_repository() {
    let (_guard, repo, _env) = make_repo("nestedouter");
    let inner = repo.join("plain-nested");
    std::fs::create_dir_all(&inner).safe();
    assert_eq!(
        worktree_git::exclude_from_status(&inner, ".wefton-data/", &fresh()),
        wefton_execution_ports::process::StatusExcludeOutcome::Skipped {
            reason: wefton_execution_ports::process::StatusExcludeSkipReason::GitFailed
        }
    );
    assert!(!inner.join(".git").exists());
    assert!(!inner.join("info").join("exclude").exists());
}

#[test]
fn edge_d8_exclude_empty_repo() {
    if std::env::var_os("D8_EXCLUDE_WORKER").is_some() {
        let _outcome = worktree_git::exclude_from_status(Path::new(""), "entry", &fresh());
        assert!(!Path::new(".git").exists());
    } else {
        let guard = TempGuard::fresh("empty-repo");
        let output = std::process::Command::new(std::env::current_exe().safe())
            .args([
                "--exact",
                "u_c5_process_a_worktree_git_b::edge_d8_exclude_empty_repo",
            ])
            .env("D8_EXCLUDE_WORKER", "1")
            .current_dir(&guard.base)
            .output()
            .safe();
        assert!(output.status.success());
    }
}

#[test]
fn d12_changed_files_ignores_git_config_environment() {
    if let Some(repo) = std::env::var_os("D12_GIT_REPO") {
        let result = worktree_git::changed_files(Path::new(&repo), "HEAD", &fresh());
        // The confined read sees the repository's settings only: a global
        // excludes file hides nothing from the file list.
        assert!(
            matches!(result, Ok(ref files) if files.len() == 2 && files[0] == "ignored.txt" && files[1] == "shown.txt"),
            "global exclude was honored: {result:?}"
        );
    } else {
        let (guard, repo, env) = make_repo("d12-env");
        let excludes = guard.base.join("excludes");
        let config = guard.base.join("gitconfig");
        std::fs::write(&excludes, "ignored.txt\n").safe();
        let config_text = config.to_str().safe();
        let excludes_text = excludes.to_str().safe();
        run_git_ok(
            &repo,
            &[
                "config",
                "--file",
                config_text,
                "core.excludesFile",
                excludes_text,
            ],
            &env,
            None,
        );
        std::fs::write(repo.join("ignored.txt"), "ignored").safe();
        std::fs::write(repo.join("shown.txt"), "shown").safe();
        let output = std::process::Command::new(std::env::current_exe().safe())
            .args([
                "--exact",
                "u_c5_process_a_worktree_git_b::d12_changed_files_ignores_git_config_environment",
            ])
            .env("D12_GIT_REPO", &repo)
            .env("GIT_CONFIG_GLOBAL", &config)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .safe();
        assert!(output.status.success(), "environment worker failed");
    }
}

mod run_git_edges;
mod worktree_edges;

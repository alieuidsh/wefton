//! run_git edge and stdin-deadline tests plus the git timeout check.
use super::*;

#[test]
fn edge_run_git_empty_cwd_is_an_io_error() {
    let (_guard, _repo, env) = make_repo("emptycwd");
    let args = vec!["--version".to_string()];
    let error = worktree_git::run_git(Path::new(""), &args, &env, None, &fresh()).safe_err();
    assert!(
        error.code == ErrorCode::IoError,
        "code {:?} reason {}",
        error.code,
        reason_of(&error)
    );
}

#[test]
fn edge_run_git_version_in_repo_cwd() {
    let (_guard, repo, env) = make_repo("versioncwd");
    let args = vec!["--version".to_string()];
    let out = worktree_git::run_git(&repo, &args, &env, None, &fresh()).safe();
    assert!(String::from_utf8_lossy(&out).contains("git version"));
}

#[test]
fn edge_run_git_missing_cwd_is_an_io_error() {
    let (_guard, repo, env) = make_repo("missingcwd");
    let missing = repo.join("no-such-dir");
    let args = vec!["--version".to_string()];
    let error = worktree_git::run_git(&missing, &args, &env, None, &fresh()).safe_err();
    assert!(
        error.code == ErrorCode::IoError,
        "code {:?} reason {}",
        error.code,
        reason_of(&error)
    );
}

#[test]
fn edge_run_git_whitespace_cwd_is_an_io_error() {
    let (_guard, _repo, env) = make_repo("spacecwd");
    let args = vec!["--version".to_string()];
    let error = worktree_git::run_git(Path::new("   "), &args, &env, None, &fresh()).safe_err();
    assert!(
        error.code == ErrorCode::IoError,
        "code {:?} reason {}",
        error.code,
        reason_of(&error)
    );
}

#[test]
fn edge_run_git_empty_args_is_an_io_error() {
    let (_guard, repo, env) = make_repo("emptyargs");
    let args: Vec<String> = Vec::new();
    let error = worktree_git::run_git(&repo, &args, &env, None, &fresh()).safe_err();
    assert!(
        error.code == ErrorCode::IoError,
        "code {:?} reason {}",
        error.code,
        reason_of(&error)
    );
}

#[test]
fn edge_run_git_whitespace_arg_is_an_io_error() {
    let (_guard, repo, env) = make_repo("spacearg");
    let args = vec!["   ".to_string()];
    let error = worktree_git::run_git(&repo, &args, &env, None, &fresh()).safe_err();
    assert!(
        error.code == ErrorCode::IoError,
        "code {:?} reason {}",
        error.code,
        reason_of(&error)
    );
}

#[test]
fn edge_run_git_unknown_flag_is_an_io_error() {
    let (_guard, repo, env) = make_repo("badflag");
    let args = vec!["--not-a-flag-xyz".to_string()];
    let error = worktree_git::run_git(&repo, &args, &env, None, &fresh()).safe_err();
    assert!(
        error.code == ErrorCode::IoError,
        "code {:?} reason {}",
        error.code,
        reason_of(&error)
    );
}

#[test]
fn edge_run_git_exact_env_is_passed_through() {
    let guard = TempGuard::fresh("exactenv");
    let home = guard.base.join("home");
    std::fs::create_dir_all(&home).safe();
    let env = test_env(&home);
    let repo = guard.base.join("repo");
    init_repo(&repo, &env);
    let empty: BTreeMap<String, String> = BTreeMap::new();
    let version = vec!["--version".to_string()];
    let out = worktree_git::run_git(&repo, &version, &empty, None, &fresh()).safe();
    assert!(String::from_utf8_lossy(&out).contains("git version"));
    let ident = vec!["var".to_string(), "GIT_AUTHOR_IDENT".to_string()];
    let out = worktree_git::run_git(&repo, &ident, &env, None, &fresh()).safe();
    assert!(String::from_utf8_lossy(&out).contains("test@example.com"));
}

#[test]
fn edge_run_git_no_stdin_returns_output() {
    let (_guard, repo, env) = make_repo("nostdin");
    let args = vec!["--version".to_string()];
    let out = worktree_git::run_git(&repo, &args, &env, None, &fresh()).safe();
    assert!(String::from_utf8_lossy(&out).contains("git version"));
}

#[test]
fn edge_run_git_binary_stdin_is_passed_through() {
    let (_guard, repo, env) = make_repo("binstdin");
    let args = vec!["stripspace".to_string()];
    let out = worktree_git::run_git(&repo, &args, &env, Some(b"x\xff\n"), &fresh()).safe();
    assert!(out == b"x\xff\n".to_vec(), "binary output differs");
}

struct SleeperGuard {
    pidfile: PathBuf,
    finished: bool,
}

impl SleeperGuard {
    fn terminate(&mut self) -> bool {
        if self.finished {
            return true;
        }
        // The pid file is written by the sleeper's own shell inside the child, so
        // it exists only if the child got that far before the 500 ms deadline
        // fired. run_git_with_timeout returns only after the child is verified
        // dead, so a pid file that is missing (or still empty) now never
        // appears: under load git was stopped before its alias ran and there is
        // no sleeper to terminate.
        let pid = match std::fs::read_to_string(&self.pidfile) {
            Ok(pid) if !pid.trim().is_empty() => pid.trim().to_string(),
            _ => {
                self.finished = true;
                return true;
            }
        };
        let _ = std::process::Command::new("kill").arg(&pid).status();
        for _ in 0..100 {
            let alive = std::process::Command::new("kill")
                .args(["-0", &pid])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|status| status.success());
            if !alive {
                self.finished = true;
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        false
    }
}

impl Drop for SleeperGuard {
    fn drop(&mut self) {
        let _ = self.terminate();
    }
}

#[test]
fn edge_run_git_large_stdin_deadline_when_child_never_reads() {
    let (guard, _repo, env) = make_repo("stdinhang");
    let mut sleeper = SleeperGuard {
        pidfile: guard.base.join("sleeper.pid"),
        finished: false,
    };
    // No repository: repo-configured aliases are neutralized in R5, so the
    // stdin-deadline check runs against a plain folder with an argv alias.
    // A bare `sleep` still never reads its stdin.
    let plain = guard.base.join("plain");
    std::fs::create_dir(&plain).safe();
    let input = vec![b'x'; 131_072];
    let res = worktree_git::run_git_with_timeout(
        &plain,
        &[
            "-c".to_string(),
            "alias.hang=!sleep 10".to_string(),
            "hang".to_string(),
        ],
        &env,
        Some(&input),
        std::time::Duration::from_millis(500),
        &fresh(),
    );
    let gone = sleeper.terminate();
    assert!(gone, "sleeper did not terminate");
    assert!(matches!(
        res,
        Err(e) if e.code == ErrorCode::IoError
            && matches!(
                e.details.get("reason"),
                Some(JsonValue::String(r)) if r == "deadline"
            )
    ));
}

#[cfg(target_os = "linux")]
#[test]
fn edge_run_git_deadline_already_expired_is_the_deadline_outcome_and_starts_no_child() {
    let (guard, repo, env) = make_repo("expiredspawn");
    let marker = guard.base.join("started");
    let alias = format!("!touch '{}'", marker.display());
    direct_config(&repo, "alias.mark", &alias, &env);
    let res = worktree_git::run_git_with_timeout(
        &repo,
        &["mark".to_string()],
        &env,
        None,
        std::time::Duration::ZERO,
        &fresh(),
    );
    assert!(
        matches!(
            res,
            Err(ref e) if e.code == ErrorCode::IoError
                && matches!(
                    e.details.get("reason"),
                    Some(JsonValue::String(r)) if r == "deadline"
                )
        ),
        "expected the deadline outcome, got {:?}",
        res.as_ref()
            .map(|_| ())
            .map_err(|e| e.details.get("reason").cloned())
    );
    assert!(!marker.exists(), "a child was started");
}

#[cfg(target_os = "linux")]
#[test]
fn edge_run_git_missing_program_stays_a_spawn_error_with_its_text() {
    let (guard, _repo, mut env) = make_repo("nogit");
    // No repository: the command runs directly, so a missing program is
    // the spawn error it always was. (A repository command runs confined
    // with the sandbox's own fixed program paths.)
    let plain = guard.base.join("plain");
    std::fs::create_dir(&plain).safe();
    env.insert("PATH".to_string(), "/nonexistent-wefton-path".to_string());
    let res = worktree_git::run_git_with_timeout(
        &plain,
        &["--version".to_string()],
        &env,
        None,
        std::time::Duration::from_secs(30),
        &fresh(),
    );
    let error = res.safe_err();
    assert!(error.code == ErrorCode::IoError, "code {:?}", error.code);
    assert!(
        reason_of(&error) == "No such file or directory (os error 2)",
        "reason {}",
        reason_of(&error)
    );
}

#[test]
fn edge_run_git_empty_string_arg_is_an_io_error() {
    let (_guard, repo, env) = make_repo("emptystringarg");
    let args = vec!["".to_string()];
    let error = worktree_git::run_git(&repo, &args, &env, None, &fresh()).safe_err();
    assert!(
        error.code == ErrorCode::IoError,
        "code {:?} reason {}",
        error.code,
        reason_of(&error)
    );
}

#[test]
fn edge_run_git_duplicate_flag_is_an_io_error() {
    let (_guard, repo, env) = make_repo("dupflag");
    let args = vec!["--version".to_string(), "--version".to_string()];
    let error = worktree_git::run_git(&repo, &args, &env, None, &fresh()).safe_err();
    assert!(
        error.code == ErrorCode::IoError,
        "code {:?} reason {}",
        error.code,
        reason_of(&error)
    );
}

#[test]
fn edge_run_git_large_stdin_deadline_control() {
    let (guard, _repo, env) = make_repo("stdin-control");
    let plain = guard.base.join("plain");
    std::fs::create_dir(&plain).safe();
    let input = vec![b'x'; 131_072];
    let result = worktree_git::run_git(
        &plain,
        &[
            "-c".to_string(),
            "alias.hang=!sleep 0".to_string(),
            "hang".to_string(),
        ],
        &env,
        Some(&input),
        &fresh(),
    );
    assert!(
        matches!(result, Ok(ref out) if out.is_empty()),
        "control failed"
    );
}

#[cfg(unix)]
#[test]
fn run_git_exited_child_with_open_descendant_pipes_is_bounded() {
    let (guard, _repo, env) = make_repo("descendant");
    // No repository: the command runs directly, so a descendant that holds
    // the pipes open must hit the reader deadline. (A repository command
    // runs confined, where the namespace reaps descendants with it.)
    let plain = guard.base.join("plain");
    std::fs::create_dir(&plain).safe();
    let pidfile = guard.base.join("sleeper.pid");
    let alias = format!("!sleep 120 & echo $! > '{}'", pidfile.display());
    let setting = format!("alias.pipewait={alias}");
    let result = worktree_git::run_git_with_timeout(
        &plain,
        &["-c".to_string(), setting, "pipewait".to_string()],
        &env,
        None,
        std::time::Duration::from_millis(500),
        &fresh(),
    );
    if let Ok(pid) = std::fs::read_to_string(&pidfile) {
        let _ = std::process::Command::new("kill").arg(pid.trim()).status();
    }
    assert!(
        matches!(result, Err(ref e) if e.code == ErrorCode::IoError
        && matches!(e.details.get("reason"), Some(JsonValue::String(reason)) if reason == "deadline")),
        "expected deadline"
    );
}

#[test]
fn edge_run_git_empty_input() {
    let (_guard, repo, env) = make_repo("empty-input");
    let output = worktree_git::run_git(
        &repo,
        &["stripspace".to_string()],
        &env,
        Some(&[]),
        &fresh(),
    )
    .safe();
    assert!(output.is_empty());
}

#[test]
fn g10f_git_timeout_is_sixty_seconds() {
    assert_eq!(
        worktree_git::git_timeout(),
        std::time::Duration::from_secs(60)
    );
}

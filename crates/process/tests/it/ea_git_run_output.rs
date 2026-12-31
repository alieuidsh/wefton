use std::path::PathBuf;
use wefton_contracts::child_env::ChildEnvironment;
use wefton_execution_ports::process::GitRunPort;
use wefton_foundation::core_error::{ErrorCode, JsonValue, wefton_error};
use wefton_foundation::git_repo::GitRepo;
use wefton_process::worktree_git::{GitRunAdapter, run_git, run_git_output};

struct Repo(PathBuf);
impl Repo {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "wefton-git-output-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir(&path).unwrap();
        assert!(
            std::process::Command::new("git")
                .arg("init")
                .arg("-q")
                .arg(&path)
                .status()
                .unwrap()
                .success()
        );
        Self(path)
    }
}
impl Drop for Repo {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn env() -> ChildEnvironment {
    std::env::vars().collect()
}
fn args(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn completed_output_and_legacy_error() {
    let repo = Repo::new();
    let env = env();
    let fresh = GitRepo::wefton_made();
    let success = args(&["rev-parse", "--is-inside-work-tree"]);
    let output = run_git_output(&repo.0, &success, &env, None, &fresh).unwrap();
    assert_eq!(output.exit_code, 0);
    assert_eq!(output.stdout, b"true\n");
    assert!(output.stderr.is_empty());
    assert_eq!(
        run_git(&repo.0, &success, &env, None, &fresh).unwrap(),
        output.stdout
    );

    let missing = args(&["rev-parse", "--verify", "refs/heads/missing"]);
    let output = run_git_output(&repo.0, &missing, &env, None, &fresh).unwrap();
    assert_ne!(output.exit_code, 0);
    assert!(!output.stderr.is_empty());
    let reason: String = String::from_utf8_lossy(&output.stderr)
        .trim()
        .chars()
        .take(500)
        .collect();
    let details = [("reason".to_owned(), JsonValue::String(reason))]
        .into_iter()
        .collect();
    let expected = wefton_error(
        ErrorCode::IoError,
        "git rev-parse failed",
        &details,
        &wefton_foundation::redact::held_value_registry(),
    );
    assert_eq!(
        run_git(&repo.0, &missing, &env, None, &fresh).unwrap_err(),
        expected
    );
}

#[test]
fn stdin_and_port_adapter() {
    let repo = Repo::new();
    let env = env();
    let fresh = GitRepo::wefton_made();
    let args = args(&["hash-object", "--stdin"]);
    let port: &dyn GitRunPort = &GitRunAdapter;
    let output = port
        .run_git(&repo.0, &args, &env, Some(b"hello\n"), &fresh)
        .unwrap();
    assert_eq!(output.exit_code, 0);
    assert_eq!(output.stdout, b"ce013625030ba8dba906f756967f9e9ca394464a\n");
    assert!(output.stderr.is_empty());
    assert_eq!(
        output,
        run_git_output(&repo.0, &args, &env, Some(b"hello\n"), &fresh).unwrap()
    );
}

#[cfg(target_os = "linux")]
#[test]
fn pipe_held_by_grandchild_surfaces_deadline_and_kills_it() {
    use std::os::unix::fs::PermissionsExt;
    use wefton_process::worktree_git::run_git_output_with_timeout;
    let dir = std::env::temp_dir().join(format!("wefton-git-pipe-{}", std::process::id()));
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let gc = dir.join("grandchild");
    let git = bin.join("git");
    std::fs::write(
        &git,
        format!(
            "#!/bin/sh\nsleep 30 & echo $! > '{}'\nexit 0\n",
            gc.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut env = env();
    env.insert(
        "PATH".into(),
        format!(
            "{}:{}",
            bin.display(),
            std::env::var("PATH").unwrap_or_default()
        ),
    );
    let fresh = GitRepo::wefton_made();
    let error = run_git_output_with_timeout(
        &dir,
        &args(&["status"]),
        &env,
        None,
        std::time::Duration::from_millis(300),
        &fresh,
    )
    .expect_err("pipe held by grandchild must surface");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("deadline".into()))
    );
    let pid: u32 = std::fs::read_to_string(&gc)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while std::path::Path::new(&format!("/proc/{pid}")).exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "grandchild {pid} survived"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn crprocess_07_relative_cwd() {
    if let Some(mode) = std::env::var_os("CRPROCESS_07_REL_MODE") {
        let mode = mode.to_string_lossy();
        let rel = std::path::Path::new(mode.as_ref());
        let env = env();
        let fresh = GitRepo::wefton_made();
        let out = run_git_output(
            rel,
            &args(&["rev-parse", "--show-toplevel"]),
            &env,
            None,
            &fresh,
        )
        .unwrap();
        assert_eq!(out.exit_code, 0);
        let got = std::path::Path::new(std::str::from_utf8(&out.stdout).unwrap().trim())
            .canonicalize()
            .unwrap();
        let expected = rel.canonicalize().unwrap();
        assert_eq!(got, expected);
        let abs_out = run_git_output(
            &expected,
            &args(&["rev-parse", "--show-toplevel"]),
            &env,
            None,
            &fresh,
        )
        .unwrap();
        assert_eq!(abs_out.exit_code, 0);
        let abs_got = std::path::Path::new(std::str::from_utf8(&abs_out.stdout).unwrap().trim())
            .canonicalize()
            .unwrap();
        assert_eq!(got, abs_got);
        let tag = run_git_output(rel, &args(&["tag", "outer-only"]), &env, None, &fresh).unwrap();
        assert_eq!(tag.exit_code, 0);
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let init = |p: &std::path::Path| {
        std::fs::create_dir_all(p).unwrap();
        let run = |a: &[&str]| {
            let o = std::process::Command::new("git")
                .current_dir(p)
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .args(a)
                .output()
                .unwrap();
            assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        };
        run(&["init", "-q"]);
        run(&[
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "init",
        ]);
    };
    let outer = dir.path().join("repo");
    let inner = outer.join("repo");
    let solo = dir.path().join("solo");
    init(&outer);
    init(&inner);
    init(&solo);
    for name in ["repo", "solo"] {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .current_dir(dir.path())
            .args(["--exact", "ea_git_run_output::crprocess_07_relative_cwd"])
            .env("CRPROCESS_07_REL_MODE", name)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "relative cwd helper ({name}) failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let outer_tag = std::process::Command::new("git")
        .current_dir(&outer)
        .args(["tag", "--list", "outer-only"])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&outer_tag.stdout).trim(),
        "outer-only"
    );
    let inner_tag = std::process::Command::new("git")
        .current_dir(&inner)
        .args(["tag", "--list", "outer-only"])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&inner_tag.stdout).trim().is_empty());
}

#[test]
fn crprocess_07_git_cap() {
    let repo = Repo::new();
    let env = env();
    let fresh = GitRepo::wefton_made();
    let cap = wefton_process::worktree_git::git_capture_limit();
    let hash_blob = |size: usize| -> String {
        let mut child = std::process::Command::new("git")
            .current_dir(&repo.0)
            .args(["hash-object", "-w", "--stdin"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        {
            use std::io::Write;
            let mut stdin = child.stdin.take().unwrap();
            let chunk = vec![b'a'; 1024 * 1024];
            let mut remaining = size;
            while remaining > 0 {
                let n = remaining.min(chunk.len());
                stdin.write_all(&chunk[..n]).unwrap();
                remaining -= n;
            }
        }
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    let exact_oid = hash_blob(cap);
    let over_oid = hash_blob(cap + 1);
    let exact_args = args(&["cat-file", "blob", &exact_oid]);
    let exact_out = run_git_output(&repo.0, &exact_args, &env, None, &fresh).unwrap();
    assert_eq!(exact_out.exit_code, 0);
    assert_eq!(exact_out.stdout.len(), cap);
    assert_eq!(
        run_git(&repo.0, &exact_args, &env, None, &fresh)
            .unwrap()
            .len(),
        cap
    );

    let over_args = args(&["cat-file", "blob", &over_oid]);
    let over_out = match run_git_output(&repo.0, &over_args, &env, None, &fresh) {
        Err(err) => err,
        Ok(out) => panic!(
            "stdout above cap must return error, got exit={} len={}",
            out.exit_code,
            out.stdout.len()
        ),
    };
    assert_eq!(
        over_out.details.get("reason"),
        Some(&JsonValue::String("output_overflow".into()))
    );
    let over_legacy = match run_git(&repo.0, &over_args, &env, None, &fresh) {
        Err(err) => err,
        Ok(bytes) => panic!(
            "legacy run_git must fail on overflow, got len={}",
            bytes.len()
        ),
    };
    assert_eq!(
        over_legacy.details.get("reason"),
        Some(&JsonValue::String("output_overflow".into()))
    );

    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::PermissionsExt;
        // A stderr firehose through real git: a `!` alias runs a script
        // kept in the repository (visible inside the sandbox too), which
        // spews past the cap on stderr and exits zero. A fake `git` on
        // the search path cannot work: confined git resolves its program
        // from the sandbox's own search path, never the caller's.
        let script = repo.0.join("firehose.sh");
        std::fs::write(
            &script,
            format!("#!/bin/sh\nhead -c {} /dev/zero >&2\nexit 0\n", cap + 1),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        // Single-quoted: the repository path carries `ThreadId(2)`,
        // and git runs `!` aliases through the shell. Double quotes
        // would be stripped by git's config parsing of `-c`.
        let alias = format!("alias.firehose=!'{}'", script.to_str().unwrap());
        let err = match run_git_output(
            &repo.0,
            &args(&["-c", &alias, "firehose"]),
            &env,
            None,
            &fresh,
        ) {
            Err(err) => err,
            Ok(out) => panic!(
                "stderr above cap must return error, got exit={} stderr_len={}",
                out.exit_code,
                out.stderr.len()
            ),
        };
        assert_eq!(
            err.details.get("reason"),
            Some(&JsonValue::String("output_overflow".into()))
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn crprocess_07_env_bytes() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use wefton_execution_ports::process::StatusExcludeOutcome;
    if let Some(repo) = std::env::var_os("CRPROCESS_07_ENV_REPO") {
        let repo = PathBuf::from(repo);
        let fresh = GitRepo::wefton_made();
        let files = wefton_process::worktree_git::changed_files(&repo, "HEAD", &fresh).unwrap();
        assert_eq!(files, vec!["note.txt".to_string()]);
        let outcome =
            wefton_process::worktree_git::exclude_from_status(&repo, ".env-entry/", &fresh);
        assert_eq!(outcome, StatusExcludeOutcome::Applied);
        return;
    }
    let repo = Repo::new();
    let commit = std::process::Command::new("git")
        .current_dir(&repo.0)
        .args([
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "init",
        ])
        .status()
        .unwrap();
    assert!(commit.success());
    std::fs::write(repo.0.join("note.txt"), b"hello").unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "ea_git_run_output::crprocess_07_env_bytes"])
        .env("CRPROCESS_07_ENV_REPO", &repo.0)
        .env("CRPROCESS_07_BAD_ENV", OsStr::from_bytes(b"bad\xffvalue"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "helper panicked or failed on non-UTF-8 env var: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(std::fs::read(repo.0.join("note.txt")).unwrap(), b"hello");
}

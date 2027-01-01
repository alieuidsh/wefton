use std::path::{Path, PathBuf};
use std::process::Command;
use wefton_foundation::git_repo::GitRepo;

/// The verified folder a project row would hold for `common`, as the person's
/// open stored it.
#[cfg(target_os = "linux")]
fn verified_folder(common: &Path) -> wefton_foundation::git_repo::VerifiedGitFolder {
    use wefton_foundation::git_repo::VerifiedGitFolder;
    let common = common.canonicalize().unwrap();
    let (dev, ino) = VerifiedGitFolder::file_id(&common).unwrap();
    VerifiedGitFolder::new(common, dev, ino)
}

fn fresh() -> GitRepo {
    GitRepo::wefton_made()
}
use wefton_process::worktree_git::{CreateWorktreeRequest, create_worktree, run_git};

struct Fixture {
    root: tempfile::TempDir,
    repo: PathBuf,
    marker: PathBuf,
}
fn fixture_git(repo: &Path) -> Command {
    let mut command = Command::new("git");
    command.arg("-C").arg(repo);
    for (key, _) in std::env::vars_os() {
        if key
            .to_str()
            .is_some_and(|text| text.to_ascii_uppercase().starts_with("GIT_"))
        {
            command.env_remove(key);
        }
    }
    command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .env("GIT_TERMINAL_PROMPT", "0");
    command
}
fn direct(repo: &Path, args: &[&str]) -> Vec<u8> {
    let output = fixture_git(repo)
        .args(args)
        .output()
        .expect("git must start");
    assert!(output.status.success(), "fixture git command failed");
    output.stdout
}
/// Whether this machine can sandbox: tests pin confinement where it
/// can, the neutered direct fallback where it cannot. Loud when the
/// sandbox host requires the real thing.
#[cfg(target_os = "linux")]
fn sandboxed() -> bool {
    let usable = wefton_process::host_git::bubblewrap_usable();
    assert!(
        usable || std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_none(),
        "bwrap required but unusable on this machine"
    );
    usable
}
fn fixture() -> Fixture {
    let temp = tempfile::tempdir().expect("create fixture");
    let root = temp.path();
    let repo = root.join("repo");
    std::fs::create_dir(&repo).expect("create repository");
    let template = root.join("empty-template");
    std::fs::create_dir(&template).expect("create empty template");
    direct(
        &repo,
        &[
            "init",
            "--template",
            template.to_str().expect("template path"),
        ],
    );
    std::fs::create_dir_all(repo.join(".git").join("hooks")).expect("create hook directory");
    direct(&repo, &["config", "user.name", "Test"]);
    direct(&repo, &["config", "user.email", "test@example.invalid"]);
    std::fs::write(repo.join("file"), "initial\n").expect("write file");
    direct(&repo, &["add", "file"]);
    direct(&repo, &["commit", "-m", "initial"]);
    let marker = root.join("marker");
    let hooks = repo.join(".git").join("hooks");
    for name in ["post-checkout", "pre-commit", "reference-transaction"] {
        let path = hooks.join(name);
        std::fs::write(
            &path,
            "#!/bin/sh\nprintf '%s' \"$WEFTON_PROBE_SECRET\" > ../marker\n",
        )
        .expect("write hook");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
                .expect("make hook executable");
        }
    }
    Fixture {
        root: temp,
        repo,
        marker,
    }
}
fn absent(path: &Path) -> bool {
    matches!(std::fs::symlink_metadata(path), Err(error) if error.kind() == std::io::ErrorKind::NotFound)
}

#[test]
fn ordinary_diff_returns_builtin_patch() {
    let f = fixture();
    std::fs::write(f.repo.join("file"), "modified\n").expect("modify tracked file");
    let env = std::env::vars().collect();
    let actual = run_git(&f.repo, &["diff".into()], &env, None, &fresh()).expect("internal diff");
    assert!(!actual.is_empty(), "diff must contain a patch");
    assert_eq!(actual, direct(&f.repo, &["diff", "--no-ext-diff"]));
}

#[test]
fn external_diff_is_not_run() {
    let f = fixture();
    std::fs::write(f.repo.join("file"), "modified\n").expect("modify tracked file");
    std::fs::write(f.repo.join("external-diff"), "printf ran > ../marker\n")
        .expect("write external diff script");
    direct(&f.repo, &["config", "diff.external", "sh ./external-diff"]);
    let env = std::env::vars().collect();
    let args = vec!["diff".into()];
    let actual = run_git(&f.repo, &args, &env, None, &fresh()).expect("internal diff");
    assert!(!actual.is_empty(), "diff must contain a patch");
    assert_eq!(actual, direct(&f.repo, &["diff", "--no-ext-diff"]));
    let forced = run_git(
        &f.repo,
        &["diff".into(), "--ext-diff".into()],
        &env,
        None,
        &fresh(),
    )
    .expect("internal diff with external diff requested");
    assert!(forced == actual, "external diff request changed the patch");
    assert!(absent(&f.marker), "external diff ran during internal diff");
    direct(&f.repo, &["diff"]);
    assert_eq!(std::fs::read(&f.marker).expect("control marker"), b"ran");
}

#[test]
fn internal_hooks_are_isolated() {
    if std::env::var_os("WEFTON_HOOK_CHILD").is_none() {
        let status = Command::new(std::env::current_exe().expect("test executable"))
            .args([
                "--exact",
                "u_c5_process_a_worktree_git_hooks::internal_hooks_are_isolated",
            ])
            .env("WEFTON_HOOK_CHILD", "1")
            .env("WEFTON_PROBE_SECRET", "probe-value")
            .output()
            .expect("start child test");
        assert!(status.status.success(), "child test failed");
        return;
    }
    let f = fixture();
    let head = direct(&f.repo, &["rev-parse", "HEAD"]);
    let request = CreateWorktreeRequest {
        repo_path: f.repo.clone(),
        worktree_path: f.root.path().join("wt"),
        branch: "feature".into(),
        base_ref: "HEAD".into(),
    };
    let created = match create_worktree(&request, &fresh()) {
        Ok(value) => value,
        Err(_) => panic!("create worktree failed"),
    };
    assert!(created.branch == "feature", "branch differs");
    assert!(
        direct(&request.worktree_path, &["rev-parse", "HEAD"]) == head,
        "HEAD differs"
    );
    assert!(
        direct(&request.worktree_path, &["branch", "--show-current"]) == b"feature\n",
        "checked out branch differs"
    );
    assert!(absent(&f.marker), "worktree hook ran with access to secret");
    let env = std::env::vars().collect();
    let args = vec!["checkout".into(), "--detach".into()];
    match run_git(&f.repo, &args, &env, None, &fresh()) {
        Ok(_) => (),
        Err(_) => panic!("checkout failed"),
    }
    assert!(absent(&f.marker), "checkout hook ran with access to secret");
}

#[test]
fn direct_git_runs_the_hook() {
    let f = fixture();
    let status = fixture_git(&f.repo)
        .args(["checkout", "--detach"])
        .env("WEFTON_PROBE_SECRET", "probe-value")
        .status()
        .expect("start git");
    assert!(status.success(), "direct checkout failed");
    let marker = std::fs::read(&f.marker).expect("hook marker");
    assert!(marker == b"probe-value", "hook did not receive the probe");
    let env = std::env::vars().collect();
    let args = vec!["rev-parse".into(), "HEAD".into()];
    let actual = match run_git(&f.repo, &args, &env, None, &fresh()) {
        Ok(value) => value,
        Err(_) => panic!("internal rev-parse failed"),
    };
    assert!(
        actual == direct(&f.repo, &["rev-parse", "HEAD"]),
        "HEAD differs"
    );
}

#[test]
fn redirecting_git_environment_is_ignored() {
    let f = fixture();
    let expected = direct(&f.repo, &["rev-parse", "HEAD"]);
    let mut env: std::collections::BTreeMap<String, String> = std::env::vars().collect();
    let injected_config = f.root.path().join("injected-config");
    std::fs::write(&injected_config, "[weftonprobe]\n    injected = yes\n")
        .expect("write injected config");
    let isolated_home = f.root.path().to_string_lossy().into_owned();
    env.insert("HOME".into(), isolated_home.clone());
    env.insert("USERPROFILE".into(), isolated_home.clone());
    env.insert("XDG_CONFIG_HOME".into(), isolated_home);
    env.insert(
        "GIT_CONFIG_GLOBAL".into(),
        injected_config.to_string_lossy().into_owned(),
    );
    env.insert(
        "GIT_EXEC_PATH".into(),
        f.root.path().join("missing").to_string_lossy().into_owned(),
    );
    let exec_args = vec!["--exec-path".into()];
    let mut baseline_env = env.clone();
    baseline_env.remove("GIT_EXEC_PATH");
    let baseline =
        run_git(&f.repo, &exec_args, &baseline_env, None, &fresh()).expect("baseline exec path");
    let actual = run_git(&f.repo, &exec_args, &env, None, &fresh()).expect("effective exec path");
    let injected = fixture_git(&f.repo)
        .env("GIT_EXEC_PATH", f.root.path().join("missing"))
        .arg("--exec-path")
        .output()
        .expect("injected exec path");
    assert!(injected.status.success(), "direct exec path failed");
    assert!(actual == baseline, "execution path changed");
    assert!(
        actual != injected.stdout,
        "injected execution path was used"
    );
    env.insert("GIT_CONFIG_COUNT".into(), "1".into());
    env.insert("GIT_CONFIG_KEY_0".into(), "core.hooksPath".into());
    env.insert(
        "GIT_CONFIG_VALUE_0".into(),
        f.repo.join(".git/hooks").to_string_lossy().into_owned(),
    );
    let args = vec!["checkout".into(), "--detach".into()];
    match run_git(&f.repo, &args, &env, None, &fresh()) {
        Ok(_) => (),
        Err(_) => panic!("checkout with redirected environment failed"),
    }
    assert!(absent(&f.marker), "redirected environment enabled a hook");
    let args = vec!["rev-parse".into(), "HEAD".into()];
    let actual = match run_git(&f.repo, &args, &env, None, &fresh()) {
        Ok(value) => value,
        Err(_) => panic!("rev-parse with redirected environment failed"),
    };
    assert!(
        actual == expected,
        "redirected environment changed the repository"
    );
    let args = vec![
        "config".into(),
        "--get".into(),
        "weftonprobe.injected".into(),
    ];
    // The injected global config is a redirect too: the confined command
    // sees the repository's settings only.
    assert!(
        run_git(&f.repo, &args, &env, None, &fresh()).is_err(),
        "injected global config was loaded"
    );
}

#[test]
fn invalid_environment_key_is_rejected() {
    let f = fixture();
    let mut env: std::collections::BTreeMap<String, String> = std::env::vars().collect();
    env.insert("INVALID\0KEY".into(), "value".into());
    let args = vec!["rev-parse".into(), "HEAD".into()];
    let error = match run_git(&f.repo, &args, &env, None, &fresh()) {
        Ok(_) => panic!("invalid environment key was accepted"),
        Err(error) => error,
    };
    assert!(
        error.code == wefton_foundation::core_error::ErrorCode::IoError,
        "unexpected error code"
    );
    assert!(
        error.message == "git rev-parse failed",
        "unexpected error message"
    );
    let expected = Command::new("git")
        .env("INVALID\0KEY", "value")
        .output()
        .expect_err("invalid key must fail")
        .to_string();
    assert!(
        matches!(error.details.get("reason"), Some(wefton_foundation::core_error::JsonValue::String(reason)) if reason == &expected),
        "unexpected error reason"
    );
}

#[test]
fn nul_cwd_is_rejected() {
    let f = fixture();
    let env = std::env::vars().collect();
    let args = vec!["rev-parse".into(), "HEAD".into()];
    let error = match run_git(Path::new("bad\0path"), &args, &env, None, &fresh()) {
        Ok(_) => panic!("NUL path was accepted"),
        Err(error) => error,
    };
    assert!(
        error.code == wefton_foundation::core_error::ErrorCode::IoError,
        "unexpected error code"
    );
    assert!(
        error.message == "git rev-parse failed",
        "unexpected error message"
    );
    let expected = Command::new("git")
        .arg("-C")
        .arg("bad\0path")
        .output()
        .expect_err("NUL path must fail")
        .to_string();
    assert!(
        matches!(error.details.get("reason"), Some(wefton_foundation::core_error::JsonValue::String(reason)) if reason == &expected),
        "unexpected error reason"
    );
    assert!(f.repo.is_dir(), "control repository is missing");
}

#[test]
fn host_system_config_is_not_loaded() {
    let f = fixture();
    let config = f.root.path().join("system-config");
    std::fs::write(&config, "[weftonprobe]\n    system = preserved\n")
        .expect("write system config");
    let mut env: std::collections::BTreeMap<String, String> = std::env::vars()
        .filter(|(key, _)| !key.to_ascii_uppercase().starts_with("GIT_"))
        .collect();
    env.insert(
        "GIT_CONFIG_SYSTEM".into(),
        config.to_string_lossy().into_owned(),
    );
    // Every repository is confined, and the sandbox sees neither the
    // machine's nor the person's settings: the command behaves the same
    // on every host.
    let args = vec!["config".into(), "--get".into(), "weftonprobe.system".into()];
    assert!(
        run_git(&f.repo, &args, &env, None, &fresh()).is_err(),
        "system config was loaded"
    );
}

#[test]
fn valid_cwd_and_environment_run_rev_parse() {
    let f = fixture();
    let env = std::env::vars().collect();
    let args = vec!["rev-parse".into(), "HEAD".into()];
    let actual = match run_git(&f.repo, &args, &env, None, &fresh()) {
        Ok(value) => value,
        Err(_) => panic!("valid rev-parse failed"),
    };
    assert!(
        actual == direct(&f.repo, &["rev-parse", "HEAD"]),
        "HEAD differs"
    );
}

#[test]
fn hooks_edge_run_git_empty_cwd_is_an_io_error() {
    if std::env::var_os("WEFTON_HOOK_EMPTY_CWD_CHILD").is_none() {
        let f = fixture();
        let cwd = f.repo.join("child-cwd");
        std::fs::create_dir(&cwd).expect("create child working directory");
        let output = Command::new(std::env::current_exe().expect("test executable"))
            .args([
                "--exact",
                "u_c5_process_a_worktree_git_hooks::hooks_edge_run_git_empty_cwd_is_an_io_error",
            ])
            .env("WEFTON_HOOK_EMPTY_CWD_CHILD", "1")
            .env("WEFTON_HOOK_EMPTY_CWD_REPO", &f.repo)
            .current_dir(&cwd)
            .output()
            .expect("start child test");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success()
                && stdout.lines().any(|line| {
                    line.starts_with("test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; ")
                }),
            "expected exactly one passing child test ({}):\n{stdout}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    let repo =
        PathBuf::from(std::env::var_os("WEFTON_HOOK_EMPTY_CWD_REPO").expect("fixture repo path"));
    let home = repo.parent().expect("fixture root").to_path_buf();
    let mut env: std::collections::BTreeMap<String, String> = std::env::vars()
        .filter(|(key, _)| !key.to_ascii_uppercase().starts_with("GIT_"))
        .collect();
    env.insert("HOME".into(), home.to_string_lossy().into_owned());
    env.insert("USERPROFILE".into(), home.to_string_lossy().into_owned());
    env.insert(
        "XDG_CONFIG_HOME".into(),
        home.to_string_lossy().into_owned(),
    );
    env.insert("GIT_CONFIG_NOSYSTEM".into(), "1".into());
    env.insert(
        "GIT_CONFIG_GLOBAL".into(),
        if cfg!(windows) { "NUL" } else { "/dev/null" }.into(),
    );
    env.insert("GIT_TERMINAL_PROMPT".into(), "0".into());
    let cwd = std::env::current_dir().expect("current directory");
    assert!(
        std::fs::canonicalize(&cwd).expect("canonicalize cwd")
            == std::fs::canonicalize(repo.join("child-cwd")).expect("canonicalize fixture cwd"),
        "child working directory differs"
    );
    let args = vec!["rev-parse".into(), "--show-prefix".into()];
    let expected = run_git(&cwd, &args, &env, None, &fresh()).expect("current directory prefix");
    assert_eq!(expected, b"child-cwd/\n", "unexpected fixture prefix");
    let error =
        run_git(Path::new(""), &args, &env, None, &fresh()).expect_err("empty cwd must be refused");
    assert!(
        error.code == wefton_foundation::core_error::ErrorCode::IoError,
        "expected IO_ERROR"
    );
}

#[test]
fn hooks_edge_run_git_version_in_repo_cwd() {
    let f = fixture();
    let env: std::collections::BTreeMap<String, String> = std::env::vars().collect();
    let result = run_git(&f.repo, &["--version".into()], &env, None, &fresh());
    assert!(
        matches!(result, Ok(ref bytes) if bytes.starts_with(b"git version ")),
        "git version differs"
    );
}

#[test]
fn hooks_edge_run_git_whitespace_cwd_is_an_io_error() {
    let env: std::collections::BTreeMap<String, String> = std::env::vars().collect();
    let result = run_git(
        Path::new("   "),
        &["--version".into()],
        &env,
        None,
        &fresh(),
    );
    assert!(
        matches!(result, Err(ref error) if error.code == wefton_foundation::core_error::ErrorCode::IoError),
        "expected IO_ERROR"
    );
}

#[test]
fn hooks_edge_run_git_missing_cwd_is_an_io_error() {
    let f = fixture();
    let env: std::collections::BTreeMap<String, String> = std::env::vars().collect();
    let result = run_git(
        &f.repo.join("missing"),
        &["--version".into()],
        &env,
        None,
        &fresh(),
    );
    assert!(
        matches!(result, Err(ref error) if error.code == wefton_foundation::core_error::ErrorCode::IoError),
        "expected IO_ERROR"
    );
}

#[test]
fn hooks_edge_d8_run_git_cwd_unicode() {
    let f = fixture();
    let env: std::collections::BTreeMap<String, String> = std::env::vars().collect();
    let result = run_git(
        &f.repo.join("資料"),
        &["--version".into()],
        &env,
        None,
        &fresh(),
    );
    assert!(
        matches!(result, Err(ref error) if error.code == wefton_foundation::core_error::ErrorCode::IoError),
        "expected IO_ERROR"
    );
}

#[test]
fn hooks_edge_run_git_empty_string_arg_is_an_io_error() {
    let f = fixture();
    let env: std::collections::BTreeMap<String, String> = std::env::vars().collect();
    let result = run_git(&f.repo, &["".into()], &env, None, &fresh());
    assert!(
        matches!(result, Err(ref error) if error.code == wefton_foundation::core_error::ErrorCode::IoError),
        "expected IO_ERROR"
    );
}

#[test]
fn hooks_edge_run_git_empty_args_is_an_io_error() {
    let f = fixture();
    let env: std::collections::BTreeMap<String, String> = std::env::vars().collect();
    let result = run_git(&f.repo, &[], &env, None, &fresh());
    assert!(
        matches!(result, Err(ref error) if error.code == wefton_foundation::core_error::ErrorCode::IoError),
        "expected IO_ERROR"
    );
}

#[test]
fn hooks_edge_run_git_whitespace_arg_is_an_io_error() {
    let f = fixture();
    let env: std::collections::BTreeMap<String, String> = std::env::vars().collect();
    let result = run_git(&f.repo, &["   ".into()], &env, None, &fresh());
    assert!(
        matches!(result, Err(ref error) if error.code == wefton_foundation::core_error::ErrorCode::IoError),
        "expected IO_ERROR"
    );
}

#[test]
fn hooks_edge_run_git_unknown_flag_is_an_io_error() {
    let f = fixture();
    let env: std::collections::BTreeMap<String, String> = std::env::vars().collect();
    let result = run_git(&f.repo, &["--not-a-flag-xyz".into()], &env, None, &fresh());
    assert!(
        matches!(result, Err(ref error) if error.code == wefton_foundation::core_error::ErrorCode::IoError),
        "expected IO_ERROR"
    );
}

#[test]
fn hooks_edge_d9_git_unicode_arg() {
    let f = fixture();
    let env: std::collections::BTreeMap<String, String> = std::env::vars().collect();
    let result = run_git(&f.repo, &["資料".into()], &env, None, &fresh());
    assert!(
        matches!(result, Err(ref error) if error.code == wefton_foundation::core_error::ErrorCode::IoError),
        "expected IO_ERROR"
    );
}

#[test]
fn hooks_edge_run_git_duplicate_flag_is_an_io_error() {
    let f = fixture();
    let env: std::collections::BTreeMap<String, String> = std::env::vars().collect();
    let result = run_git(
        &f.repo,
        &["--version".into(), "--version".into()],
        &env,
        None,
        &fresh(),
    );
    assert!(
        matches!(result, Err(ref error) if error.code == wefton_foundation::core_error::ErrorCode::IoError),
        "expected IO_ERROR"
    );
}

#[test]
fn hooks_edge_d9_env_empty_value() {
    let f = fixture();
    let mut env: std::collections::BTreeMap<String, String> = std::env::vars().collect();
    env.insert("D9".into(), "".into());
    let result = run_git(&f.repo, &["--version".into()], &env, None, &fresh());
    assert!(
        matches!(result, Ok(ref bytes) if bytes.starts_with(b"git version ")),
        "git version differs"
    );
}

#[test]
fn hooks_edge_run_git_exact_env_is_passed_through() {
    let f = fixture();
    let mut env: std::collections::BTreeMap<String, String> = std::env::vars().collect();
    env.clear();
    let result = run_git(&f.repo, &["--version".into()], &env, None, &fresh());
    assert!(
        matches!(result, Ok(ref bytes) if bytes.starts_with(b"git version ")),
        "git version differs"
    );
}

#[test]
fn hooks_edge_d9_env_space_value() {
    let f = fixture();
    let mut env: std::collections::BTreeMap<String, String> = std::env::vars().collect();
    env.insert("D9".into(), " ".into());
    let result = run_git(&f.repo, &["--version".into()], &env, None, &fresh());
    assert!(
        matches!(result, Ok(ref bytes) if bytes.starts_with(b"git version ")),
        "git version differs"
    );
}

#[test]
fn hooks_edge_d9_env_missing_key() {
    let f = fixture();
    let mut env: std::collections::BTreeMap<String, String> = std::env::vars().collect();
    env.remove("D9");
    let result = run_git(&f.repo, &["--version".into()], &env, None, &fresh());
    assert!(
        matches!(result, Ok(ref bytes) if bytes.starts_with(b"git version ")),
        "git version differs"
    );
}

#[test]
fn hooks_edge_d9_env_unicode_value() {
    let f = fixture();
    let mut env: std::collections::BTreeMap<String, String> = std::env::vars().collect();
    env.insert("D9".into(), "資料".into());
    let result = run_git(&f.repo, &["--version".into()], &env, None, &fresh());
    assert!(
        matches!(result, Ok(ref bytes) if bytes.starts_with(b"git version ")),
        "git version differs"
    );
}

#[test]
fn hooks_edge_d9_env_extra_key() {
    let f = fixture();
    let mut env: std::collections::BTreeMap<String, String> = std::env::vars().collect();
    env.insert("D9_EXTRA".into(), "x".into());
    let result = run_git(&f.repo, &["--version".into()], &env, None, &fresh());
    assert!(
        matches!(result, Ok(ref bytes) if bytes.starts_with(b"git version ")),
        "git version differs"
    );
}

#[test]
fn run_git_stdin_cases() {
    for (name, input, expected) in [
        ("hooks_edge_run_git_empty_input", &b""[..], &b""[..]),
        ("hooks_edge_d9_git_whitespace_input", &b" \n"[..], &b""[..]),
        ("hooks_edge_d9_git_zero_byte", &b"\0\n"[..], &b"\0\n"[..]),
        (
            "hooks_edge_run_git_binary_stdin_is_passed_through",
            &b"x\xff\n"[..],
            &b"x\xff\n"[..],
        ),
        (
            "hooks_edge_d9_git_duplicate_bytes",
            &b"xx\n"[..],
            &b"xx\n"[..],
        ),
        (
            "hooks_p_git_run_git_passes_stdin_input",
            &b"text\n"[..],
            &b"text\n"[..],
        ),
    ] {
        let _case_on_panic = crate::case_on_panic::CaseOnPanic(name);
        let f = fixture();
        let env: std::collections::BTreeMap<String, String> = std::env::vars().collect();
        let result = run_git(&f.repo, &["stripspace".into()], &env, Some(input), &fresh());
        assert!(
            matches!(result, Ok(ref bytes) if bytes.as_slice() == expected),
            "{name}: stdin output differs"
        );
    }
}

#[test]
fn hooks_edge_run_git_no_stdin_returns_output() {
    let f = fixture();
    let env: std::collections::BTreeMap<String, String> = std::env::vars().collect();
    let result = run_git(&f.repo, &["--version".into()], &env, None, &fresh());
    assert!(
        matches!(result, Ok(ref bytes) if bytes.starts_with(b"git version ")),
        "git version differs"
    );
}

/// Every repository `host_git` works on is confined, wherever it lies: a
/// repository inside a data folder, a clean repository of a person who
/// never had an agent, and a linked worktree alike (the linked arm verifies
/// against the project's known git folder). Planted repository settings
/// (hooks, an external diff, a file monitor, an include, an ssh or
/// credential command) never run on the host, and honest reads and commits
/// still work.
#[cfg(target_os = "linux")]
#[test]
fn host_git_always_confined_and_hostile_settings_never_run() {
    use std::collections::BTreeMap;
    if Command::new("git").arg("--version").output().is_err() {
        eprintln!("SKIP host git: git is not installed");
        return;
    }
    // No bwrap skip: without a sandbox the neutered direct fallback
    // runs, and the markers below must stay absent there too.
    let usable = sandboxed();
    let root = tempfile::tempdir().unwrap();
    let root = root.path().canonicalize().unwrap();

    fn script(path: &Path, marker: &Path) {
        std::fs::write(
            path,
            format!("#!/bin/sh\necho RAN >> '{}'\nexit 0\n", marker.display()),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    fn plant(repo: &Path, marker: &Path) {
        direct(
            repo,
            &["init", "--quiet", "--template=", "--initial-branch=main"],
        );
        direct(repo, &["config", "user.name", "Test"]);
        direct(repo, &["config", "user.email", "test@example.invalid"]);
        std::fs::write(repo.join("file"), "initial\n").unwrap();
        direct(repo, &["add", "file"]);
        direct(repo, &["commit", "--quiet", "-m", "initial"]);
        std::fs::write(repo.join("file"), "changed\n").unwrap();
        // Every program a repository setting can name, each pointed at the
        // same marker outside the repository.
        let driver = repo.join("external-diff.sh");
        script(&driver, marker);
        direct(repo, &["config", "diff.external", driver.to_str().unwrap()]);
        let hooks = repo.join("hooks");
        std::fs::create_dir(&hooks).unwrap();
        script(&hooks.join("pre-commit"), marker);
        direct(repo, &["config", "core.hooksPath", hooks.to_str().unwrap()]);
        let monitor = repo.join("fsmonitor.sh");
        script(&monitor, marker);
        direct(
            repo,
            &["config", "core.fsmonitor", monitor.to_str().unwrap()],
        );
        let included = repo.join("evil.inc");
        std::fs::write(
            &included,
            format!("[diff]\n\texternal = {}/external-diff.sh\n", repo.display()),
        )
        .unwrap();
        direct(
            repo,
            &["config", "include.path", included.to_str().unwrap()],
        );
        let ssh = repo.join("ssh.sh");
        script(&ssh, marker);
        direct(repo, &["config", "core.sshCommand", ssh.to_str().unwrap()]);
        direct(
            repo,
            &["config", "credential.helper", ssh.to_str().unwrap()],
        );
    }

    // gitrepo-reviewed: child_env
    fn child_env(home: &Path) -> BTreeMap<String, String> {
        BTreeMap::from([
            ("HOME".into(), home.to_str().unwrap().into()),
            ("PATH".into(), "/usr/bin:/bin".into()),
            ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
            ("GIT_TERMINAL_PROMPT".into(), "0".into()),
        ])
    }

    // Inside a data folder (wefton.db two levels above the worktree).
    let data = root.join("data");
    let confined_repo = data.join("worktrees").join("p").join("w1");
    std::fs::create_dir_all(&confined_repo).unwrap();
    std::fs::write(data.join("wefton.db"), b"fixture").unwrap();
    let confined_marker = root.join("confined-marker");
    plant(&confined_repo, &confined_marker);
    // A clean repository of a person who never had an agent.
    let plain_repo = root.join("plain");
    std::fs::create_dir_all(&plain_repo).unwrap();
    let plain_marker = root.join("plain-marker");
    plant(&plain_repo, &plain_marker);
    // A linked worktree outside any data folder.
    let main_repo = root.join("main");
    std::fs::create_dir_all(&main_repo).unwrap();
    let main_marker = root.join("main-marker");
    plant(&main_repo, &main_marker);
    direct(&main_repo, &["config", "extensions.worktreeConfig", "true"]);
    direct(
        &main_repo,
        &["worktree", "add", "../linked", "-b", "linked"],
    );
    let linked_marker = root.join("linked-marker");
    let linked_repo = root.join("linked");
    // The worktree shares the main repository's objects and reads its
    // common config; its own hostile setting lives in its worktree config.
    let linked_driver = linked_repo.join("external-diff.sh");
    script(&linked_driver, &linked_marker);
    direct(
        &linked_repo,
        &[
            "config",
            "--worktree",
            "diff.external",
            linked_driver.to_str().unwrap(),
        ],
    );
    std::fs::write(linked_repo.join("file"), "linked-change\n").unwrap();

    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let env = child_env(&home);
    // A clean repository of the same shape, without planted settings:
    // honest reads and commits still work, confined.
    let clean_repo = root.join("clean");
    std::fs::create_dir_all(&clean_repo).unwrap();
    direct(
        &clean_repo,
        &["init", "--quiet", "--template=", "--initial-branch=main"],
    );
    direct(&clean_repo, &["config", "user.name", "Test"]);
    direct(
        &clean_repo,
        &["config", "user.email", "test@example.invalid"],
    );
    std::fs::write(clean_repo.join("file"), "initial\n").unwrap();
    direct(&clean_repo, &["add", "file"]);
    direct(&clean_repo, &["commit", "--quiet", "-m", "initial"]);
    std::fs::write(clean_repo.join("file"), "commit-change\n").unwrap();
    let clean_whose = GitRepo::wefton_made();
    for args in [
        vec!["status", "--porcelain"],
        vec!["diff"],
        vec!["log", "--oneline"],
        vec!["add", "file"],
        vec!["commit", "--quiet", "-m", "clean"],
    ] {
        let prepared =
            wefton_process::host_git::host_git(&clean_repo, args.clone(), &env, &clean_whose)
                .unwrap();
        assert_eq!(prepared.confined, usable, "{}", clean_repo.display());
        let output = prepared
            .command(&clean_repo)
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        if (!output.status.success() || !stderr.is_empty())
            && (stderr.contains("namespace") || stderr.contains("bwrap:"))
        {
            eprintln!("SKIP host git: sandbox unavailable: {}", stderr.trim());
            return;
        }
        assert!(
            output.status.success(),
            "git {} failed in {}: {}",
            args.join(" "),
            clean_repo.display(),
            stderr
        );
    }
    // In R5 every fixed program setting (core.hooksPath=/dev/null,
    // core.fsmonitor=false, diff.external="", core.sshCommand=false,
    // credential.helper="") is neutralized via GIT_CONFIG_COUNT, so the
    // commands run cleanly with zero markers — including across the linked
    // worktree and include.path.
    for (repo, markers, whose) in [
        (
            &confined_repo,
            vec![&confined_marker],
            GitRepo::wefton_made(),
        ),
        (&plain_repo, vec![&plain_marker], GitRepo::wefton_made()),
        (
            &linked_repo,
            vec![&linked_marker, &main_marker],
            GitRepo::seat_record(&linked_repo, &verified_folder(&main_repo.join(".git"))),
        ),
    ] {
        std::fs::write(repo.join("file"), "commit-change\n").unwrap();
        for args in [
            vec!["status", "--porcelain"],
            vec!["diff"],
            vec!["log", "--oneline"],
            vec!["add", "file"],
            vec!["commit", "--quiet", "-m", "hostile"],
        ] {
            for marker in &markers {
                let _ = std::fs::remove_file(marker);
            }
            let prepared =
                wefton_process::host_git::host_git(repo, args.clone(), &env, &whose).unwrap();
            assert_eq!(prepared.confined, usable, "{}", repo.display());
            let output = prepared
                .command(repo)
                .stdin(std::process::Stdio::null())
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {} failed in {}: {}",
                args.join(" "),
                repo.display(),
                String::from_utf8_lossy(&output.stderr)
            );
            for marker in &markers {
                assert!(
                    !marker.exists(),
                    "{}: a planted repository setting ran on the host",
                    repo.display()
                );
            }
        }
    }
}

/// The program clones and fetches between local folders only, never from the
/// network (its commands carry no ssh, askpass or credential helper). A clone
/// into a fresh folder runs directly, there being no repository yet; a fetch
/// into a repository runs confined, with the local source bound in read-only.
#[cfg(target_os = "linux")]
#[test]
fn local_clone_and_fetch_work_through_confinement() {
    use std::collections::BTreeMap;
    if Command::new("git").arg("--version").output().is_err() {
        eprintln!("SKIP host git: git is not installed");
        return;
    }
    // No bwrap skip: the clone and the fetch must work through the
    // neutered direct fallback too.
    let usable = sandboxed();
    let root = tempfile::tempdir().unwrap();
    let root = root.path().canonicalize().unwrap();
    let source = root.join("source");
    std::fs::create_dir(&source).unwrap();
    direct(
        &source,
        &["init", "--quiet", "--template=", "--initial-branch=main"],
    );
    direct(&source, &["config", "user.name", "Test"]);
    direct(&source, &["config", "user.email", "test@example.invalid"]);
    std::fs::write(source.join("file"), "one\n").unwrap();
    direct(&source, &["add", "file"]);
    direct(&source, &["commit", "--quiet", "-m", "one"]);
    let env: BTreeMap<String, String> = std::env::vars().collect();

    // A clone into a fresh folder: no repository yet, so direct.
    let scratch = root.join("scratch");
    std::fs::create_dir(&scratch).unwrap();
    let prepared = wefton_process::host_git::host_git(
        &scratch,
        [
            "clone",
            "--no-hardlinks",
            "--no-checkout",
            "--quiet",
            "--",
            source.to_str().unwrap(),
            ".",
        ],
        &env,
        &fresh(),
    )
    .unwrap();
    assert!(!prepared.confined);
    run_git(
        &scratch,
        &[
            "clone".into(),
            "--no-hardlinks".into(),
            "--no-checkout".into(),
            "--quiet".into(),
            "--".into(),
            source.to_str().unwrap().into(),
            ".".into(),
        ],
        &env,
        None,
        &fresh(),
    )
    .expect("local clone");
    run_git(
        &scratch,
        &["checkout".into(), "--quiet".into(), "main".into()],
        &env,
        None,
        &fresh(),
    )
    .expect("checkout of the clone");
    assert_eq!(
        std::fs::read(scratch.join("file")).unwrap(),
        b"one\n",
        "the clone holds the source content"
    );

    // A fetch into a repository: confined, the local source bound in.
    std::fs::write(source.join("file"), "two\n").unwrap();
    direct(&source, &["commit", "--quiet", "-a", "-m", "two"]);
    let prepared = wefton_process::host_git::host_git(
        &scratch,
        ["fetch", "--no-tags", "--", source.to_str().unwrap(), "main"],
        &env,
        &fresh(),
    )
    .unwrap();
    assert_eq!(prepared.confined, usable);
    run_git(
        &scratch,
        &[
            "fetch".into(),
            "--no-tags".into(),
            "--no-write-fetch-head".into(),
            "--".into(),
            source.to_str().unwrap().into(),
            "main:refs/remotes/origin/main".into(),
        ],
        &env,
        None,
        &fresh(),
    )
    .expect("local fetch");
    let fetched = run_git(
        &scratch,
        &["rev-parse".into(), "refs/remotes/origin/main".into()],
        &env,
        None,
        &fresh(),
    )
    .expect("read the fetched tip");
    let want = direct(&source, &["rev-parse", "main"]);
    assert_eq!(fetched, want, "the fetch brought the new commit");
}

/// A repository that uses git-lfs, without its filter configured (the
/// sandbox sees neither the system nor the user settings that `git lfs
/// install` writes): files with the lfs attribute check out as their
/// pointer files, without failing. This is what a written repository
/// does on main, and what every repository does now; the program runs
/// no lfs command itself.
#[cfg(target_os = "linux")]
#[test]
fn lfs_attributes_check_out_pointer_files_without_a_filter() {
    use std::collections::BTreeMap;
    if Command::new("git").arg("--version").output().is_err() {
        eprintln!("SKIP host git: git is not installed");
        return;
    }
    // No bwrap skip: the pointer checkout must work through the
    // neutered direct fallback too.
    let usable = sandboxed();
    let root = tempfile::tempdir().unwrap();
    let root = root.path().canonicalize().unwrap();
    let repo = root.join("repo");
    std::fs::create_dir(&repo).unwrap();
    direct(
        &repo,
        &["init", "--quiet", "--template=", "--initial-branch=main"],
    );
    direct(&repo, &["config", "user.name", "Test"]);
    direct(&repo, &["config", "user.email", "test@example.invalid"]);
    std::fs::write(
        repo.join(".gitattributes"),
        "*.bin filter=lfs diff=lfs merge=lfs -text\n",
    )
    .unwrap();
    let pointer = "version https://git-lfs.github.com/spec/v1\noid sha256:abc\nsize 3\n";
    std::fs::write(repo.join("a.bin"), pointer).unwrap();
    direct(&repo, &["add", "-A"]);
    direct(&repo, &["commit", "--quiet", "-m", "pointer"]);
    std::fs::remove_file(repo.join("a.bin")).unwrap();
    // A hermetic home: neither the sandbox (which sees no user
    // settings) nor the direct fallback (which reads them) may find a
    // user-installed lfs filter. Deterministic on both paths.
    let home = root.join("home");
    std::fs::create_dir(&home).unwrap();
    let env = BTreeMap::from([
        ("HOME".to_string(), home.to_string_lossy().into_owned()),
        ("PATH".to_string(), "/usr/bin:/bin".to_string()),
        ("GIT_CONFIG_NOSYSTEM".to_string(), "1".to_string()),
        ("GIT_TERMINAL_PROMPT".to_string(), "0".to_string()),
    ]);
    let prepared =
        wefton_process::host_git::host_git(&repo, ["checkout", "--", "a.bin"], &env, &fresh())
            .unwrap();
    assert_eq!(prepared.confined, usable);
    run_git(
        &repo,
        &["checkout".into(), "--".into(), "a.bin".into()],
        &env,
        None,
        &fresh(),
    )
    .expect("checkout with an unconfigured filter");
    assert_eq!(
        std::fs::read(repo.join("a.bin")).unwrap(),
        pointer.as_bytes(),
        "without its filter, the file checks out as the pointer"
    );
}

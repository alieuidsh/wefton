use wefton_contracts::child_env::ChildEnvironment;
use wefton_execution_ports::process::{GitRunOutput, GitRunPort};
use wefton_foundation::core_error::WeftonError;
use wefton_process::worktree_git::{GitRunAdapter, run_git_output};

type GitOutputFn = fn(
    &std::path::Path,
    &[String],
    &ChildEnvironment,
    Option<&[u8]>,
    &wefton_foundation::git_repo::GitRepo,
) -> Result<GitRunOutput, WeftonError>;

#[test]
fn output_signature_and_adapter_result() {
    let _: GitOutputFn = run_git_output;
    // Case (d) needs a folder wefton itself made: the test runner's own checkout
    // may be a linked worktree, whose pointer no value here vouches for.
    let made = tempfile::tempdir().unwrap();
    let cwd = made.path().to_path_buf();
    let args = vec!["--version".to_owned()];
    let mut env: ChildEnvironment = std::env::vars().collect();
    env.insert(
        "GIT_CEILING_DIRECTORIES".to_owned(),
        cwd.to_string_lossy().into_owned(),
    );
    let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
    let direct = run_git_output(&cwd, &args, &env, None, &fresh).unwrap();
    let adapted = GitRunAdapter
        .run_git(&cwd, &args, &env, None, &fresh)
        .unwrap();
    assert_eq!(adapted.exit_code, 0, "completed code");
    assert!(
        adapted.stdout.starts_with(b"git version "),
        "version output"
    );
    assert!(adapted.stderr.is_empty(), "empty stderr");
    assert_eq!(adapted.exit_code, direct.exit_code, "forwarded code");
    assert_eq!(adapted.stdout, direct.stdout, "forwarded stdout");
    assert_eq!(adapted.stderr, direct.stderr, "forwarded stderr");
}

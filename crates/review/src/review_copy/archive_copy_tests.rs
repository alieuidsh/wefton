use super::super::fs_walk::descriptor_text_with_commit;
use super::super::fs_walk::parse_descriptor;
use std::sync::Mutex;

#[test]
fn descriptor_commit_round_trip() {
    let envelope = std::path::Path::new("/data/review-copies/isolated-review-0001");
    let root = std::path::Path::new("/data/review-copies");
    let work = std::path::Path::new("/work/repo");
    let sha = "4f53cda18c2baa0c0354bb5f9a3ecbe5ed12ab4d8e11ba873c2f11161202b945";
    let base = "0123456789abcdef0123456789abcdef01234567";
    let text = descriptor_text_with_commit(envelope, root, work, Some(sha), Some(base));
    let parsed = parse_descriptor(&text).expect("descriptor parses");
    assert_eq!(parsed.0, envelope.to_string_lossy());
    assert!(text.contains(sha), "commit recorded: {text}");
    assert!(text.contains(base), "base recorded: {text}");
    let plain = descriptor_text_with_commit(envelope, root, work, None, None);
    assert!(parse_descriptor(&plain).is_some());
    assert!(!plain.contains("commit"), "no commit recorded: {plain}");
    assert!(!plain.contains("base"), "no base recorded: {plain}");
}

struct Capture {
    argv: Mutex<Vec<Vec<String>>>,
}

impl wefton_execution_ports::process::GitRunPort for Capture {
    fn run_git(
        &self,
        _cwd: &std::path::Path,
        args: &[String],
        _env: &wefton_contracts::child_env::ChildEnvironment,
        _stdin: Option<&[u8]>,
        _repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<
        wefton_execution_ports::process::GitRunOutput,
        wefton_foundation::core_error::WeftonError,
    > {
        self.argv.lock().expect("argv").push(args.to_vec());
        Ok(wefton_execution_ports::process::GitRunOutput {
            exit_code: 0,
            stdout: b"0123456789abcdef0123456789abcdef01234567\n".to_vec(),
            stderr: Vec::new(),
        })
    }
}

/// Table row: the copy's streamed and single git commands go through the one
/// function (a name list or object read never sees a replace ref).
#[test]
fn review_git_argv_of_streamed_and_run_git() {
    let git = Capture {
        argv: Mutex::new(Vec::new()),
    };
    let repo = crate::review_repo::ReviewRepo::test_repo();
    let mut input = &[][..];
    let made = wefton_foundation::git_repo::GitRepo::wefton_made();
    super::streamed(
        &git,
        &repo,
        &["ls-tree", "-r", "-z", "HEAD"],
        Some(&mut input),
        &mut |_| Ok(()),
        &made,
    )
    .expect("streamed");
    super::worktree_head_git(&git, std::path::Path::new("/tmp"), &made).expect("head");
    let argv = git.argv.lock().expect("argv");
    assert_eq!(argv.len(), 2);
    for command in argv.iter() {
        assert_eq!(command[0], "--no-replace-objects", "{command:?}");
        assert!(
            command
                .windows(2)
                .any(|pair| pair[0] == "-c" && pair[1] == "core.fsmonitor=false"),
            "{command:?}"
        );
        assert!(
            !command.contains(&"--ignore-submodules=none".to_string()),
            "{command:?}"
        );
    }
}

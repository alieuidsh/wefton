//! ACCEPTANCE:
use std::sync::{Arc, Mutex};

use crate::harness;
use wefton_contracts::child_env::ChildEnvironment;
use wefton_execution_ports::process::{GitRunOutput, GitRunPort};
use wefton_foundation::core_error::WeftonError;
use wefton_review::review_copy::archive_copy::review_copies_with_git;
use wefton_review::review_copy::create_review_copy;
use wefton_state_ports::store::StatePorts;

struct GitRecorder {
    seen: Mutex<Vec<Vec<String>>>,
}

impl GitRecorder {
    fn run_real(
        cwd: &std::path::Path,
        args: &[String],
        input: &[u8],
    ) -> Result<GitRunOutput, WeftonError> {
        use std::io::Write;
        let mut child = std::process::Command::new("git")
            .current_dir(cwd)
            .args(args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("git spawn");
        child
            .stdin
            .take()
            .expect("git stdin")
            .write_all(input)
            .expect("feed git");
        let output = child.wait_with_output().expect("git wait");
        Ok(GitRunOutput {
            exit_code: output.status.code().unwrap_or(-1),
            stdout: output.stdout,
            stderr: output.stderr,
        })
    }
}

impl GitRunPort for GitRecorder {
    fn run_git(
        &self,
        cwd: &std::path::Path,
        args: &[String],
        _env: &ChildEnvironment,
        input: Option<&[u8]>,
        _repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<GitRunOutput, WeftonError> {
        self.seen
            .lock()
            .expect("record git argv")
            .push(args.to_vec());
        Self::run_real(cwd, args, input.unwrap_or_default())
    }
}

#[test]
fn the_copy_holds_the_stored_bytes_whatever_crlf_conversion_says() {
    let state = harness::make_state();
    let (_base, data, work) = harness::setup_tree(&[("hello.txt", "hello\n")]);
    let request = harness::mkreq(&data, &work, "task_gitbytes", "agent_r", 1, 1024 * 1024);
    harness::git(&work, &["config", "core.autocrlf", "true"]);
    let runner = Arc::new(GitRecorder {
        seen: Mutex::new(Vec::new()),
    });
    let ports: Arc<dyn StatePorts> = state.clone();
    let copies = review_copies_with_git(
        ports,
        "test-project".to_string(),
        Arc::new(harness::FakeClock),
        runner.clone(),
    );
    let copy = create_review_copy(&copies, &request).expect("copy succeeds with autocrlf=true");
    assert_eq!(
        std::fs::read(copy.dir.join("hello.txt")).expect("copied file"),
        b"hello\n",
        "archived bytes must match the committed bytes exactly"
    );
    let seen = runner.seen.lock().expect("read git argv");
    // The content is read as git stores it, never through anything that converts.
    // Every argv starts with the fixed review settings; the subcommand is the tail.
    let expected = ["cat-file", "--batch", "--buffer"]
        .map(str::to_string)
        .to_vec();
    assert!(
        seen.iter().any(|argv| argv.ends_with(&expected)),
        "the copy must be made from the stored blobs, got {seen:?}"
    );
    assert!(
        !seen.iter().flatten().any(|word| word == "archive"),
        "{seen:?}"
    );
    harness::rm(&data);
    harness::rm(&work);
}

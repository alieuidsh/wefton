use wefton_projects::worktree_alloc::{branch_name_for, seat_branch_ref, stored_branch_ref};

#[test]
fn seat_branch_comes_from_what_was_written_down() {
    // Stored short and full forms both name the seat's own branch, even
    // when the seat name would derive a different one (folder worker-2).
    assert_eq!(
        stored_branch_ref(Some("wefton/p/worker")),
        Some("refs/heads/wefton/p/worker".to_owned())
    );
    assert_eq!(
        stored_branch_ref(Some("refs/heads/wefton/p/worker")),
        Some("refs/heads/wefton/p/worker".to_owned())
    );
    assert_eq!(stored_branch_ref(Some("")), None);
    assert_eq!(
        seat_branch_ref(Some("wefton/p/custom"), Some("worker"), "p"),
        Ok("refs/heads/wefton/p/custom".to_owned())
    );
    // A seat stored before branches were written down keeps the derived one.
    assert_eq!(
        seat_branch_ref(None, Some("worker"), "proj"),
        Ok("refs/heads/wefton/proj/worker".to_owned())
    );
}

#[test]
fn branch_names_follow_reference_sanitization() {
    assert!(
        branch_name_for(Some("..Hello World!!"), "--PROJECT_1234567890...")
            == Ok("wefton/project_12345678/hello-world".to_owned()),
        "named branch"
    );
    let generated = branch_name_for(None, "Project");
    assert!(
        generated
            .as_ref()
            .is_ok_and(|s| s
                .strip_prefix("wefton/project/agent-")
                .is_some_and(|v| v.len() == 6
                    && v.bytes()
                        .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)))),
        "generated branch shape"
    );
}

#[path = "u_c4_projects_d_project_store_stubs.rs"]
mod stubs;

use std::sync::{Arc, Mutex, atomic::AtomicUsize};
use wefton_contracts::child_env::ChildEnvironment;
use wefton_execution_ports::process::{GitRunOutput, GitRunPort};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_projects::worktree_alloc::{is_git_repo, worktree_alloc};
use wefton_projects::worktree_share::HostPathProbe;

fn fresh() -> wefton_foundation::git_repo::GitRepo {
    wefton_foundation::git_repo::GitRepo::wefton_made()
}

fn abs(p: &str) -> String {
    format!("{}{p}", ["", "C:"][cfg!(windows) as usize])
}
struct Paths;
struct FixturePaths;
impl HostPathProbe for FixturePaths {
    fn real_path(&self, path: &str) -> Result<Option<String>, WeftonError> {
        Ok(self
            .is_directory(path)
            .then(|| path.to_owned())
            .or_else(|| (path == abs("/parent")).then(|| abs("/resolved"))))
    }
    fn is_directory(&self, path: &str) -> bool {
        ["/repo", "/worker", "/resolved"]
            .iter()
            .any(|p| abs(p) == path)
    }
}
impl HostPathProbe for Paths {
    fn real_path(&self, _path: &str) -> Result<Option<String>, WeftonError> {
        Ok(None)
    }
    fn is_directory(&self, _path: &str) -> bool {
        false
    }
}
type RecordedCall = (String, Vec<String>, ChildEnvironment, Option<Vec<u8>>);

#[derive(Default)]
struct Git {
    calls: Mutex<Vec<RecordedCall>>,
    repairs: Mutex<Vec<Option<String>>>,
    result: Mutex<std::collections::VecDeque<Result<GitRunOutput, WeftonError>>>,
}
impl GitRunPort for Git {
    fn run_git(
        &self,
        cwd: &std::path::Path,
        args: &[String],
        env: &ChildEnvironment,
        input: Option<&[u8]>,
        repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<GitRunOutput, WeftonError> {
        self.repairs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(repo.reopen_command().map(str::to_owned));
        assert!(input.is_none(), "no stdin");
        self.calls.lock().unwrap_or_else(|e| e.into_inner()).push((
            cwd.to_string_lossy().into_owned(),
            args.to_vec(),
            env.clone(),
            input.map(<[u8]>::to_vec),
        ));
        self.result
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pop_front()
            .unwrap_or_else(|| panic!("unexpected git call"))
    }
}
fn probe_with(result: Result<GitRunOutput, WeftonError>) -> (Arc<Git>, Result<bool, WeftonError>) {
    let git = Arc::new(Git::default());
    git.result
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push_back(result);
    let env = ChildEnvironment::from([("PATH".into(), "/bin".into())]);
    let alloc = worktree_alloc(
        Arc::new(stubs::GitPorts(Arc::new(AtomicUsize::new(0)))),
        Arc::new(Paths),
        env,
        "linux",
        git.clone(),
    );
    (git, is_git_repo(&alloc, &abs("/repo"), &fresh()))
}
#[test]
fn repo_probe_forwards_project_reopen_command() {
    let git = Arc::new(Git::default());
    git.result.lock().unwrap().push_back(Ok(GitRunOutput {
        exit_code: 0,
        stdout: vec![],
        stderr: vec![],
    }));
    let command = "wefton project open --actor human:test --repo /repo --data-dir /data";
    let alloc = worktree_alloc(
        Arc::new(stubs::GitPorts(Arc::new(AtomicUsize::new(0)))),
        Arc::new(Paths),
        ChildEnvironment::new(),
        "linux",
        git.clone(),
    )
    .with_reopen_command(Some(command.into()));
    assert_eq!(is_git_repo(&alloc, &abs("/repo"), &fresh()), Ok(true));
    assert_eq!(&*git.repairs.lock().unwrap(), &[Some(command.to_owned())]);
}

#[test]
fn repo_probe_completed_and_infrastructure() {
    for (code, expected) in [(0, true), (128, false)] {
        let (git, result) = probe_with(Ok(GitRunOutput {
            exit_code: code,
            stdout: vec![],
            stderr: vec![],
        }));
        assert!(result == Ok(expected), "completed status");
        assert!(
            *git.calls.lock().unwrap_or_else(|e| e.into_inner())
                == vec![(
                    abs("/repo"),
                    vec!["rev-parse".into(), "--git-dir".into()],
                    ChildEnvironment::from([("PATH".into(), "/bin".into())]),
                    None
                )],
            "git argv and environment"
        );
    }
    let error = WeftonError {
        code: ErrorCode::IoError,
        message: "internal git failed".into(),
        details: std::collections::BTreeMap::from([(
            "reason".into(),
            JsonValue::String("cleanup_unconfirmed".into()),
        )]),
    };
    let (_, result) = probe_with(Err(error.clone()));
    assert!(result == Err(error), "infrastructure error unchanged");
}
use wefton_projects::worktree_alloc::{
    WorktreeAlloc, WriterWorktree, WriterWorktreeRequest, assert_git_worktree_of,
    ensure_writer_worktree, remove_writer_worktree, undo_writer_worktree,
};
fn output(exit_code: i32, stdout: &[u8], stderr: &[u8]) -> Result<GitRunOutput, WeftonError> {
    Ok(GitRunOutput {
        exit_code,
        stdout: stdout.to_vec(),
        stderr: stderr.to_vec(),
    })
}
fn fixture(results: Vec<Result<GitRunOutput, WeftonError>>) -> (WorktreeAlloc, Arc<Git>) {
    let git = Arc::new(Git::default());
    git.result
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .extend(results);
    let alloc = worktree_alloc(
        Arc::new(stubs::GitPorts(Arc::new(AtomicUsize::new(0)))),
        Arc::new(FixturePaths),
        ChildEnvironment::from([("PATH".into(), "/bin".into())]),
        "linux",
        git.clone(),
    );
    (alloc, git)
}
fn request(path: &str, name: &str) -> WriterWorktreeRequest {
    WriterWorktreeRequest {
        repo: Some(abs("/repo")),
        worktree: path
            .strip_prefix('/')
            .map_or_else(|| path.to_owned(), |_| abs(path)),
        name: Some(name.into()),
        project_id: "p".into(),
        verified_git_folder: None,
    }
}
fn detail(code: ErrorCode, message: &str, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.into(),
        details: std::collections::BTreeMap::from([(
            "reason".into(),
            JsonValue::String(reason.into()),
        )]),
    }
}
#[test]
fn path_validation_and_held_refusals() {
    let (alloc, git) = fixture(vec![]);
    let err = detail(
        ErrorCode::InvalidInput,
        "invalid worktree path",
        "worktree_path_invalid",
    );
    assert!(
        ensure_writer_worktree(&alloc, &request("/parent/new\nline", "x")) == Err(err.clone()),
        "newline rejected"
    );
    assert!(
        ensure_writer_worktree(&alloc, &request("/parent/new\0name", "x")) == Err(err),
        "nul rejected"
    );
    let err = detail(
        ErrorCode::InvalidInput,
        "worktree path must be absolute",
        "worktree_path_not_absolute",
    );
    assert!(
        ensure_writer_worktree(&alloc, &request("relative", "x")) == Err(err.clone()),
        "relative rejected"
    );
    let mut relative_repo = request("/parent/name", "x");
    relative_repo.repo = Some("repo".into());
    assert!(
        ensure_writer_worktree(&alloc, &relative_repo) == Err(err),
        "relative repo rejected"
    );
    let err = detail(
        ErrorCode::InvalidInput,
        "worktree parent directory is missing",
        "worktree_parent_missing",
    );
    assert!(
        ensure_writer_worktree(&alloc, &request("/missing/name", "x")) == Err(err),
        "missing parent"
    );
    let made = WriterWorktree::new(abs("/worker"), Some("wefton/p/x".into()), None);
    let rollback = undo_writer_worktree(&alloc, &abs("/repo"), &made).err();
    assert!(
        rollback.as_ref().map(|e| e.code) == Some(ErrorCode::Conflict),
        "rollback code"
    );
    assert!(
        rollback.as_ref().map(|e| e.message.as_str())
            == Some("worktree rollback ownership could not be verified"),
        "rollback message"
    );
    assert!(
        rollback.as_ref().and_then(|e| e.details.get("reason"))
            == Some(&JsonValue::String("worktree_ownership_unproven".into())),
        "rollback reason"
    );
    let removal = remove_writer_worktree(&alloc, &abs("/repo"), &abs("/worker"), false).err();
    assert!(
        removal.as_ref().map(|e| e.code) == Some(ErrorCode::Unsupported),
        "removal code"
    );
    assert!(
        removal.as_ref().map(|e| e.message.as_str()) == Some("worktree removal is not available"),
        "removal message"
    );
    assert!(
        removal.as_ref().and_then(|e| e.details.get("reason"))
            == Some(&JsonValue::String("worktree_removal_unavailable".into())),
        "removal reason"
    );
    assert!(
        git.calls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty(),
        "no children"
    );
}
#[test]
fn create_completed_failures_and_infrastructure() {
    let (alloc, _) = fixture(vec![output(128, b"", b"not git")]);
    assert!(
        ensure_writer_worktree(&alloc, &request("/parent/name", "x"))
            == Err(detail(
                ErrorCode::Unsupported,
                "writer worktree filesystem is unavailable",
                "writer_worktree_filesystem_unavailable"
            )),
        "missing filesystem owner"
    );
    let err = detail(
        ErrorCode::IoError,
        "internal git failed",
        "cleanup_unconfirmed",
    );
    let (alloc, _) = fixture(vec![Err(err.clone())]);
    assert!(
        ensure_writer_worktree(&alloc, &request("/parent/name", "x")) == Err(err),
        "infrastructure propagated"
    );
    let (alloc, git) = fixture(vec![output(0, b"", b"")]);
    let result = ensure_writer_worktree(&alloc, &request("/parent/name", "a..b"));
    assert!(result.is_err(), "invalid branch refused");
    assert!(
        git.calls.lock().unwrap_or_else(|e| e.into_inner()).len() == 1,
        "no add"
    );
}
#[test]
fn guard_success_failure_and_infrastructure() {
    let list = format!(
        "worktree {}\0HEAD abc\0\0worktree {}\0HEAD def\0\0",
        abs("/repo"),
        abs("/worker")
    );
    let (alloc, git) = fixture(vec![
        output(0, b".git\n", b""),
        output(0, format!("{}\n", abs("/worker")).as_bytes(), b""),
        output(0, list.as_bytes(), b""),
    ]);
    assert!(
        assert_git_worktree_of(&alloc, Some(&abs("/repo")), &abs("/worker"), &fresh()) == Ok(()),
        "registered worktree"
    );
    assert!(
        git.calls.lock().unwrap_or_else(|e| e.into_inner())[2].1
            == vec!["worktree", "list", "--porcelain", "-z"],
        "nul framing"
    );
    let (alloc, _) = fixture(vec![output(0, b"", b""), output(128, b"", b"not git")]);
    let error = WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!(
            "{} exists but is not a git working folder; use a git worktree of the project repo {} (git worktree add), or a new path so one is created",
            abs("/worker"),
            abs("/repo")
        ),
        details: std::collections::BTreeMap::from([
            (
                "reason".into(),
                JsonValue::String("worktree_not_git".into()),
            ),
            ("worktree".into(), JsonValue::String(abs("/worker"))),
        ]),
    };
    assert!(
        assert_git_worktree_of(&alloc, Some(&abs("/repo")), &abs("/worker"), &fresh())
            == Err(error),
        "completed failure"
    );
    let error = detail(
        ErrorCode::IoError,
        "internal git failed",
        "cleanup_unconfirmed",
    );
    let (alloc, _) = fixture(vec![output(0, b"", b""), Err(error.clone())]);
    assert!(
        assert_git_worktree_of(&alloc, Some(&abs("/repo")), &abs("/worker"), &fresh())
            == Err(error),
        "infrastructure propagated"
    );
}
#[test]
fn invalid_registry() {
    let (alloc, _) = fixture(vec![
        output(0, b"", b""),
        output(0, format!("{}\n", abs("/worker")).as_bytes(), b""),
        output(0, format!("worktree {}\n", abs("/worker")).as_bytes(), b""),
    ]);
    assert!(
        assert_git_worktree_of(&alloc, Some(&abs("/repo")), &abs("/worker"), &fresh())
            == Err(detail(
                ErrorCode::IntegrityFailure,
                "invalid worktree registry output",
                "worktree_registry_invalid"
            )),
        "malformed framing refused"
    );
}
#[test]
fn registry_infrastructure_errors_propagate() {
    let failure = detail(
        ErrorCode::IoError,
        "internal git failed",
        "cleanup_unconfirmed",
    );
    let (alloc, git) = fixture(vec![
        output(0, b".git\n", b""),
        output(0, format!("{}\n", abs("/worker")).as_bytes(), b""),
        Err(failure.clone()),
    ]);
    assert!(
        assert_git_worktree_of(&alloc, Some(&abs("/repo")), &abs("/worker"), &fresh())
            == Err(failure),
        "registry infrastructure error"
    );
    let calls = git.calls.lock().unwrap_or_else(|e| e.into_inner());
    assert!(calls.len() == 3, "three probes only");
    assert!(
        calls[2].1 == vec!["worktree", "list", "--porcelain", "-z"],
        "registry argv"
    );
}
#[test]
fn existing_directory_is_reused_without_add() {
    let list = format!(
        "worktree {}\0HEAD abc\0\0worktree {}\0HEAD def\0\0",
        abs("/repo"),
        abs("/worker")
    );
    let (alloc, git) = fixture(vec![
        output(0, b".git\n", b""),
        output(0, format!("{}\n", abs("/worker")).as_bytes(), b""),
        output(0, list.as_bytes(), b""),
    ]);
    assert!(
        ensure_writer_worktree(&alloc, &request("/worker", "x"))
            == Ok(WriterWorktree::new(abs("/worker"), None, None)),
        "existing linked worktree"
    );
    let calls = git.calls.lock().unwrap_or_else(|e| e.into_inner());
    assert!(calls.len() == 3, "three probes and no add");
    assert!(
        calls[0].1 == vec!["rev-parse", "--git-dir"],
        "repository argv"
    );
    assert!(
        calls[1].1 == vec!["rev-parse", "--show-toplevel"],
        "top argv"
    );
    assert!(
        calls[2].1 == vec!["worktree", "list", "--porcelain", "-z"],
        "registry argv"
    );
}

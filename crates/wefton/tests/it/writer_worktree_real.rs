#![cfg(any(target_os = "linux", windows))]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_process::{
    tree_supervision::native_tree_supervisor,
    worktree_git::{GitRunAdapter, run_git_output},
};
use wefton_projects::worktree_alloc::{
    WorktreeAlloc, WriterWorktree, WriterWorktreeRequest, ensure_writer_worktree,
    undo_writer_worktree, writer_worktree_alloc,
};

struct Repo {
    _temp: tempfile::TempDir,
    root: PathBuf,
    path: PathBuf,
    alloc: WorktreeAlloc,
}

impl Repo {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let path = root.join("repo");
        std::fs::create_dir(&path).unwrap();
        git(&path, &["init", "-q"]);
        commit(&path, "base");
        let alloc = writer_worktree_alloc(
            Arc::new(native_tree_supervisor(false)),
            Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(&root).unwrap()),
            std::env::vars().collect(),
            if cfg!(windows) { "win32" } else { "linux" },
            Arc::new(GitRunAdapter),
        );
        Self {
            _temp: temp,
            root,
            path,
            alloc,
        }
    }

    fn request(&self) -> WriterWorktreeRequest {
        WriterWorktreeRequest {
            repo: Some(self.path.to_str().unwrap().into()),
            worktree: self.root.join("-writer space").to_str().unwrap().into(),
            name: Some("writer".into()),
            project_id: "project".into(),
            verified_git_folder: None,
        }
    }

    fn allocate(&self) -> WriterWorktree {
        ensure_writer_worktree(&self.alloc, &self.request()).unwrap()
    }

    fn undo(
        &self,
        made: &WriterWorktree,
    ) -> Result<
        wefton_feature_ports::projects::WriterWorktreeUndo,
        wefton_foundation::core_error::WeftonError,
    > {
        undo_writer_worktree(&self.alloc, self.path.to_str().unwrap(), made)
    }
}

fn git(path: &Path, args: &[&str]) -> String {
    let args = args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
    let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
    let out = run_git_output(path, &args, &std::env::vars().collect(), None, &fresh).unwrap();
    assert_eq!(
        out.exit_code,
        0,
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn commit(path: &Path, message: &str) {
    git(
        path,
        &[
            "-c",
            "user.name=Writer",
            "-c",
            "user.email=writer@example.test",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            message,
        ],
    );
}

// On Linux a seat's worktree verifies against the project's known git folder.
#[cfg(target_os = "linux")]
// gitrepo-reviewed: git_known
fn git_known(path: &Path, args: &[&str], repo: &Path) -> String {
    let seat = wefton_foundation::git_repo::GitRepo::seat_record_or_legacy(path, None, repo);
    let args = args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
    let out = run_git_output(path, &args, &std::env::vars().collect(), None, &seat).unwrap();
    assert_eq!(
        out.exit_code,
        0,
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

#[cfg(target_os = "linux")]
fn commit_known(path: &Path, message: &str, repo: &Path) {
    git_known(
        path,
        &[
            "-c",
            "user.name=Writer",
            "-c",
            "user.email=writer@example.test",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            message,
        ],
        repo,
    );
}

#[test]
fn undo_removes_created_worktree_and_branch_and_can_be_repeated() {
    let repo = Repo::new();
    let made = repo.allocate();
    assert!(made.created);
    let branch = made.branch.as_deref().unwrap();
    #[cfg(target_os = "linux")]
    let current = git_known(
        Path::new(&made.path),
        &["branch", "--show-current"],
        &repo.path,
    );
    #[cfg(not(target_os = "linux"))]
    let current = git(Path::new(&made.path), &["branch", "--show-current"]);
    assert_eq!(current, branch);
    for _ in 0..2 {
        assert_eq!(repo.undo(&made).unwrap().kept_branch, None);
        assert!(!Path::new(&made.path).exists());
        assert!(git(&repo.path, &["branch", "--list", branch]).is_empty());
    }
}

#[test]
fn undo_refuses_replacement_without_touching_directory_or_branch() {
    let repo = Repo::new();
    let made = repo.allocate();
    std::fs::rename(&made.path, repo.root.join("moved-writer")).unwrap();
    std::fs::create_dir(&made.path).unwrap();
    let marker = Path::new(&made.path).join("unrelated");
    std::fs::write(&marker, b"unrelated").unwrap();
    let error = repo.undo(&made).unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(
        error.details["reason"],
        JsonValue::String("worktree_ownership_unproven".into())
    );
    assert!(marker.is_file());
    let source_branch = git(
        &repo.path,
        &["branch", "--list", made.branch.as_deref().unwrap()],
    );
    assert_eq!(source_branch.is_empty(), cfg!(windows));
}

#[test]
fn allocate_refuses_preexisting_branch_before_creating_directory() {
    let repo = Repo::new();
    git(&repo.path, &["branch", "wefton/project/writer"]);
    let request = repo.request();
    let error = ensure_writer_worktree(&repo.alloc, &request).unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(
        error.details["reason"],
        JsonValue::String("worktree_branch_exists".into())
    );
    assert!(!Path::new(&request.worktree).exists());
}

#[test]
fn rollback_distinguishes_a_worktree_commit_from_an_external_branch_update() {
    let repo = Repo::new();
    let made = repo.allocate();
    #[cfg(target_os = "linux")]
    commit_known(Path::new(&made.path), "worker commit", &repo.path);
    #[cfg(not(target_os = "linux"))]
    commit(Path::new(&made.path), "worker commit");
    assert_eq!(repo.undo(&made).unwrap().kept_branch, None);
    let made = repo.allocate();
    let branch = made.branch.as_deref().unwrap();
    commit(&repo.path, "external commit");
    let tip = git(&repo.path, &["rev-parse", "HEAD"]);
    git(
        &repo.path,
        &["update-ref", &format!("refs/heads/{branch}"), &tip],
    );
    assert_eq!(
        repo.undo(&made).unwrap().kept_branch.as_deref(),
        if cfg!(windows) { None } else { Some(branch) }
    );
    assert_eq!(git(&repo.path, &["rev-parse", branch]), tip);
}

#[test]
fn plain_worktree_is_owned_but_reused_directory_is_not() {
    let repo = Repo::new();
    let plain = repo.root.join("plain");
    std::fs::create_dir(&plain).unwrap();
    let mut request = repo.request();
    request.repo = Some(plain.to_str().unwrap().into());
    let made = ensure_writer_worktree(&repo.alloc, &request).unwrap();
    assert!(made.created);
    assert!(made.branch.is_none());
    let reused = ensure_writer_worktree(&repo.alloc, &request).unwrap();
    assert!(!reused.created);
    assert!(undo_writer_worktree(&repo.alloc, plain.to_str().unwrap(), &reused).is_err());
    assert!(Path::new(&made.path).is_dir());
    undo_writer_worktree(&repo.alloc, plain.to_str().unwrap(), &made).unwrap();
    assert!(!Path::new(&made.path).exists());
}

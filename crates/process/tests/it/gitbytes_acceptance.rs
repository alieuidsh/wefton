//! ACCEPTANCE:
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use wefton_process::worktree_git;

struct TempGuard {
    base: PathBuf,
}

impl TempGuard {
    fn fresh(name: &str) -> Self {
        let base = tempfile::Builder::new()
            .prefix(&format!("wefton-gitbytes-{name}-"))
            .tempdir()
            .expect("acceptance dir")
            .keep();
        Self { base }
    }
}

impl Drop for TempGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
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
                "GIT_OBJECT_DIRECTORY",
                "GIT_ALTERNATE_OBJECT_DIRECTORIES",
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

fn run_git(repo: &Path, args: &[&str], env: &BTreeMap<String, String>) -> Vec<u8> {
    let owned: Vec<String> = args.iter().map(|arg| (*arg).to_string()).collect();
    let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
    match worktree_git::run_git(repo, &owned, env, None, &fresh) {
        Ok(out) => out,
        Err(error) => panic!("fixture git {args:?} failed: {error:?}"),
    }
}

#[test]
fn fetch_remote_mapping_covers_windows_spellings() {
    assert_eq!(
        worktree_git::path_to_file_url(r"C:\repo\wt"),
        "file:///C:/repo/wt"
    );
    assert_eq!(
        worktree_git::path_to_file_url("C:/repo/wt"),
        "file:///C:/repo/wt"
    );
    assert_eq!(
        worktree_git::path_to_file_url(r"\\?\C:\repo\wt"),
        "file:///C:/repo/wt"
    );
    assert_eq!(
        worktree_git::path_to_file_url(r"\\server\share\wt"),
        "file://server/share/wt"
    );
    assert_eq!(
        worktree_git::path_to_file_url(r"\\?\UNC\server\share\wt"),
        "file://server/share/wt"
    );
    assert_eq!(
        worktree_git::path_to_file_url("/tmp/repo"),
        "file:///tmp/repo"
    );
    assert_eq!(
        worktree_git::path_to_file_url("C:/my repo/wt"),
        "file:///C:/my%20repo/wt"
    );
}

#[test]
// gitrepo-reviewed: private_copy_round_trip_binds_to_the_recorded_identity
fn private_copy_round_trip_binds_to_the_recorded_identity() {
    let guard = TempGuard::fresh("copy");
    let home = guard.base.join("home");
    std::fs::create_dir_all(&home).expect("acceptance home");
    let env = test_env(&home);
    let repo = guard.base.join("repo with spaces");
    std::fs::create_dir_all(&repo).expect("acceptance repo");
    run_git(&repo, &["init", "-b", "main"], &env);
    std::fs::write(repo.join("hello.txt"), "hello\n").expect("acceptance file");
    run_git(&repo, &["add", "hello.txt"], &env);
    run_git(&repo, &["commit", "-q", "-m", "init"], &env);
    let text = |args: &[&str]| {
        String::from_utf8(run_git(&repo, args, &env))
            .expect("utf8")
            .trim()
            .to_string()
    };
    let expected = worktree_git::WorkerSourceIdentity {
        toplevel: repo.canonicalize().expect("canonical repo"),
        common_dir: repo.join(".git").canonicalize().expect("canonical git dir"),
        head: text(&["rev-parse", "HEAD"]),
        branch: text(&["rev-parse", "--abbrev-ref", "HEAD"]),
    };
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&guard.base)
        .expect("acceptance filesystem");
    let destination = guard.base.join("copy");
    let person = wefton_foundation::git_repo::GitRepo::person_argument(&repo);
    let copy = match worktree_git::create_private_git_copy(
        &repo,
        &destination,
        &expected,
        &env,
        &fs as &dyn wefton_state_ports::filesystem::FilesystemPort,
        &person,
    ) {
        Ok(copy) => copy,
        Err(error) => panic!("private copy failed: {error:?}"),
    };
    assert_eq!(copy.head, expected.head);
    assert_ne!(copy.git_dir, expected.common_dir);
    assert!(
        copy.git_dir.starts_with(&copy.worktree),
        "copy must own its git dir"
    );
    assert_eq!(
        std::fs::read(copy.worktree.join("hello.txt")).expect("copied file"),
        b"hello\n"
    );
}

/// R8 private copy: the source is a linked worktree, verified through the record value.
#[test]
// gitrepo-reviewed: private_copy_from_a_linked_worktree_source
fn private_copy_from_a_linked_worktree_source() {
    let guard = TempGuard::fresh("linked-copy");
    let home = guard.base.join("home");
    std::fs::create_dir_all(&home).expect("acceptance home");
    let env = test_env(&home);
    let main = guard.base.join("main");
    std::fs::create_dir_all(&main).expect("acceptance main");
    run_git(&main, &["init", "-b", "main"], &env);
    std::fs::write(main.join("hello.txt"), "hello\n").expect("acceptance file");
    run_git(&main, &["add", "hello.txt"], &env);
    run_git(&main, &["commit", "-q", "-m", "init"], &env);
    let linked = guard.base.join("linked");
    run_git(
        &main,
        &["worktree", "add", linked.to_str().unwrap(), "-b", "linked"],
        &env,
    );
    assert!(linked.join(".git").is_file(), "a linked worktree");
    let person = wefton_foundation::git_repo::GitRepo::person_argument(&linked);
    let text = |args: &[&str]| {
        let owned: Vec<String> = args.iter().map(|arg| (*arg).to_string()).collect();
        String::from_utf8(
            worktree_git::run_git(&linked, &owned, &env, None, &person).expect("linked git"),
        )
        .expect("utf8")
        .trim()
        .to_string()
    };
    let expected = worktree_git::WorkerSourceIdentity {
        toplevel: linked.canonicalize().expect("canonical linked"),
        common_dir: main.join(".git").canonicalize().expect("canonical git dir"),
        head: text(&["rev-parse", "HEAD"]),
        branch: text(&["rev-parse", "--abbrev-ref", "HEAD"]),
    };
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&guard.base)
        .expect("acceptance filesystem");
    let destination = guard.base.join("copy");
    let copy = worktree_git::create_private_git_copy(
        &linked,
        &destination,
        &expected,
        &env,
        &fs as &dyn wefton_state_ports::filesystem::FilesystemPort,
        &person,
    )
    .expect("private copy from a linked source");
    assert_eq!(copy.head, expected.head);
    assert_ne!(copy.git_dir, expected.common_dir);
    assert!(
        copy.git_dir.starts_with(&copy.worktree),
        "copy must own its git dir"
    );
    assert_eq!(
        std::fs::read(copy.worktree.join("hello.txt")).expect("copied file"),
        b"hello\n"
    );
}

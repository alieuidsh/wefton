use std::path::{Path, PathBuf};
use std::process::Command;
use wefton_execution_ports::process::{
    StatusExcludeOutcome as Outcome, StatusExcludeSkipReason as Reason,
};
use wefton_foundation::git_repo::GitRepo;
use wefton_process::worktree_git::exclude_from_status;

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        Self(tempfile::tempdir().expect("create fixture").keep())
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn fresh() -> GitRepo {
    GitRepo::wefton_made()
}
fn available() -> bool {
    Command::new("git").arg("--version").output().is_ok()
}
fn git(repo: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("git output utf8")
        .trim_end()
        .to_string()
}
fn init(repo: &Path) {
    std::fs::create_dir(repo).expect("create repo");
    git(repo, &["init"]);
}
fn resolved(base: &Path, output: &str) -> PathBuf {
    let path = Path::new(output);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        base.join(path)
    }
}

#[derive(Debug, PartialEq, Eq)]
enum SnapshotEntry {
    Directory,
    File(Vec<u8>),
    Symlink(PathBuf),
}

fn snapshot(root: &Path) -> std::collections::BTreeMap<PathBuf, SnapshotEntry> {
    fn visit(
        base: &Path,
        path: &Path,
        entries: &mut std::collections::BTreeMap<PathBuf, SnapshotEntry>,
    ) {
        for item in std::fs::read_dir(path).expect("list directory") {
            let path = item.expect("entry").path();
            let kind = std::fs::symlink_metadata(&path)
                .expect("metadata")
                .file_type();
            let key = path
                .strip_prefix(base)
                .expect("relative path")
                .to_path_buf();
            let value = if kind.is_dir() {
                SnapshotEntry::Directory
            } else if kind.is_symlink() {
                SnapshotEntry::Symlink(std::fs::read_link(&path).expect("read link"))
            } else {
                SnapshotEntry::File(std::fs::read(&path).expect("read file"))
            };
            entries.insert(key, value);
            if kind.is_dir() {
                visit(base, &path, entries);
            }
        }
    }
    let mut entries = std::collections::BTreeMap::new();
    visit(root, root, &mut entries);
    entries
}

#[test]
fn a11_append_then_already_present_preserves_bytes() {
    assert!(available(), "git is required for this test");
    let fixture = Fixture::new();
    let repo = fixture.0.join("repo");
    init(&repo);
    let file = repo.join(".git/info/exclude");
    std::fs::write(&file, b"first\r\n").expect("write fixture");
    assert_eq!(
        exclude_from_status(&repo, "data/", &fresh()),
        Outcome::Applied
    );
    let after = std::fs::read(&file).expect("read exclude");
    assert_eq!(after, b"first\r\ndata/\n");
    assert_eq!(
        exclude_from_status(&repo, "data/", &fresh()),
        Outcome::AlreadyPresent
    );
    assert_eq!(std::fs::read(file).expect("read exclude"), after);
}

#[test]
fn a12_linked_worktree_uses_common_exclude() {
    assert!(available(), "git is required for this test");
    let fixture = Fixture::new();
    let repo = fixture.0.join("repo");
    init(&repo);
    git(
        &repo,
        &[
            "-c",
            "user.name=fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "--allow-empty",
            "-m",
            "fixture",
        ],
    );
    let linked = fixture.0.join("linked");
    git(
        &repo,
        &["worktree", "add", linked.to_str().expect("utf8 path")],
    );
    // On Linux a linked worktree is not followed without the project's known folder: the
    // exclusion lookups refuse, and the tree is skipped with nothing written.
    // (`exclude_from_status` has no production caller that passes a linked tree; when one
    // appears it threads the known folder through.) Elsewhere git runs directly and the
    // exclusion lands in the common folder, as before.
    #[cfg(target_os = "linux")]
    assert_eq!(
        exclude_from_status(&linked, "data/", &fresh()),
        Outcome::Skipped {
            reason: Reason::GitFailed
        }
    );
    #[cfg(not(target_os = "linux"))]
    {
        let common = resolved(&linked, &git(&linked, &["rev-parse", "--git-common-dir"]));
        let target = resolved(
            &linked,
            &git(&linked, &["rev-parse", "--git-path", "info/exclude"]),
        );
        let admin = resolved(&linked, &git(&linked, &["rev-parse", "--git-dir"]));
        assert_eq!(
            std::fs::canonicalize(&target).expect("target"),
            std::fs::canonicalize(common.join("info/exclude")).expect("common target")
        );
        let admin_before = snapshot(&admin);
        let admin_exclude = admin.join("info/exclude");
        assert!(!admin_exclude.exists());
        assert_eq!(
            exclude_from_status(&linked, "data/", &fresh()),
            Outcome::Applied
        );
        assert_eq!(snapshot(&admin), admin_before);
        let bytes = std::fs::read(&target).expect("read exclude");
        assert_eq!(
            exclude_from_status(&linked, "data/", &fresh()),
            Outcome::AlreadyPresent
        );
        assert_eq!(
            bytes
                .split(|byte| *byte == b'\n')
                .filter(|line| *line == b"data/")
                .count(),
            1
        );
        assert_eq!(std::fs::read(target).expect("read exclude"), bytes);
        assert!(!admin_exclude.exists());
        assert_eq!(snapshot(&admin), admin_before);
    }
}

#[test]
fn a14_missing_repository_identity() {
    let fixture = Fixture::new();
    let missing = fixture.0.join("missing");
    assert_eq!(
        exclude_from_status(&missing, "data/", &fresh()),
        Outcome::Skipped {
            reason: Reason::PathIdentityUnconfirmed
        }
    );
    assert!(!missing.exists());
}

#[test]
fn a14_git_lookup_failure() {
    assert!(available(), "git is required for this test");
    let fixture = Fixture::new();
    assert_eq!(
        exclude_from_status(&fixture.0, "data/", &fresh()),
        Outcome::Skipped {
            reason: Reason::GitFailed
        }
    );
    assert_eq!(std::fs::read_dir(&fixture.0).expect("list").count(), 0);
}

#[cfg(unix)]
mod isolated {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use wefton_process::worktree_git::run_git;

    fn child(fixture: &Fixture, mode: &str, extra: &[(&str, &str)]) {
        let mut command = Command::new(std::env::current_exe().expect("test binary"));
        command.args([
            "--exact",
            "u_c5_git_owned_b1a::isolated::synthetic_git_child_case",
            "--nocapture",
        ]);
        command.env("B1A_MODE", mode).env("B1A_ROOT", &fixture.0);
        for (key, value) in extra {
            command.env(key, value);
        }
        let output = command.output().expect("run child");
        assert!(
            output.status.success(),
            "child failed: {} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn synthetic_git_child_case() {
        let Ok(mode) = std::env::var("B1A_MODE") else {
            eprintln!("SKIP: only runs as a child of its parent test");
            return;
        };
        let root = PathBuf::from(std::env::var_os("B1A_ROOT").expect("root"));
        let repo = root.join("repo");
        if mode == "environment" {
            let before_dir = std::env::var_os("GIT_DIR");
            let before_tree = std::env::var_os("GIT_WORK_TREE");
            let b = root.join("other/.git");
            let before = snapshot(&b);
            assert_eq!(
                exclude_from_status(&repo, "data/", &fresh()),
                Outcome::Applied
            );
            assert_eq!(snapshot(&b), before);
            let common = resolved(&repo, &git(&repo, &["rev-parse", "--git-common-dir"]));
            let target = resolved(
                &repo,
                &git(&repo, &["rev-parse", "--git-path", "info/exclude"]),
            );
            assert_eq!(
                std::fs::canonicalize(&target).expect("target"),
                std::fs::canonicalize(common.join("info/exclude")).expect("common target")
            );
            let contents = std::fs::read(&target).expect("read A exclude");
            assert_eq!(
                contents
                    .split(|byte| *byte == b'\n')
                    .filter(|line| *line == b"data/")
                    .count(),
                1
            );
            assert_eq!(std::env::var_os("GIT_DIR"), before_dir);
            assert_eq!(std::env::var_os("GIT_WORK_TREE"), before_tree);
            let env = std::env::vars().collect();
            let args = vec!["rev-parse".to_string(), "--absolute-git-dir".to_string()];
            let output = run_git(&repo, &args, &env, None, &fresh()).expect("ordinary git");
            let actual = std::fs::canonicalize(String::from_utf8(output).expect("utf8").trim())
                .expect("git dir");
            assert_eq!(
                actual,
                std::fs::canonicalize(root.join("other/.git")).expect("other git")
            );
        } else if mode == "scrub" {
            assert_eq!(
                exclude_from_status(&repo, "data/", &fresh()),
                Outcome::Applied
            );
            let observed =
                std::fs::read_to_string(root.join("git-env")).expect("lookup environment");
            let git_vars: Vec<_> = observed
                .lines()
                .filter(|line| line.starts_with("GIT_"))
                .collect();

            assert_eq!(git_vars.len(), 3);
            assert_eq!(
                git_vars
                    .iter()
                    .filter(|line| **line == "GIT_TERMINAL_PROMPT=0")
                    .count(),
                3
            );
            assert!(
                !git_vars
                    .iter()
                    .any(|line| line.starts_with("GIT_CEILING_DIRECTORIES="))
            );
        } else {
            let expected = match mode.as_str() {
                "invalid" | "empty" | "nul" | "multiple" => Reason::PathInvalid,
                "cleanup" => Reason::CleanupUnconfirmed,
                "missing_common" => Reason::PathIdentityUnconfirmed,
                _ => Reason::PathOutsideGitDir,
            };
            let common = root.join("common");
            let sibling = root.join("common-sibling");
            let outside = root.join("outside");
            let before = (snapshot(&common), snapshot(&sibling), snapshot(&outside));
            assert_eq!(
                exclude_from_status(&repo, "data/", &fresh()),
                Outcome::Skipped { reason: expected }
            );
            assert_eq!(
                (snapshot(&common), snapshot(&sibling), snapshot(&outside)),
                before
            );
        }
    }

    #[test]
    fn a9_git_environment_is_scrubbed_only_for_exclusion() {
        assert!(available(), "git is required for this test");
        let fixture = Fixture::new();
        init(&fixture.0.join("repo"));
        init(&fixture.0.join("other"));
        let other_git = fixture.0.join("other/.git");
        let other = fixture.0.join("other");
        child(
            &fixture,
            "environment",
            &[
                ("GIT_DIR", other_git.to_str().expect("path")),
                ("GIT_WORK_TREE", other.to_str().expect("path")),
                ("GIT_INDEX_FILE", "/nonexistent/b1a-index"),
            ],
        );
    }

    fn fake_fixture(mode: &str) {
        let fixture = Fixture::new();
        std::fs::create_dir(fixture.0.join("repo")).expect("repo");
        for dir in ["common/info", "common-sibling/info", "outside"] {
            std::fs::create_dir_all(fixture.0.join(dir)).expect("directory");
            std::fs::write(fixture.0.join(dir).join("exclude"), b"sentinel\n").expect("sentinel");
        }
        let bin = fixture.0.join("bin");
        std::fs::create_dir(&bin).expect("bin");
        let script = bin.join("git");
        std::fs::write(&script, br##"#!/bin/sh
/usr/bin/env >> "$B1A_ROOT/git-env"
case "$B1A_MODE" in cleanup) printf 'cleanup_unconfirmed\n' >&2; exit 1;; esac
case "$*" in
  *--show-toplevel*) printf '%s\n' "$B1A_ROOT/repo";;
  *--git-common-dir*)
    if [ "$B1A_MODE" = missing_common ]; then printf '%s\n' "$B1A_ROOT/missing"; else printf '%s\n' "$B1A_ROOT/common"; fi;;
  *) case "$B1A_MODE" in
    invalid) printf '\377\n';;
    empty) printf '\n';;
    nul) printf 'abc\000def\n';;
    multiple) printf 'abc\ndef\n';;
    scrub) printf '%s\n' "$B1A_ROOT/common/info/exclude";;
    sibling) printf '%s\n' "$B1A_ROOT/common-sibling/info/exclude";;
    wrong_target) printf '%s\n' "$B1A_ROOT/common/info/other";;
    *) printf '%s\n' "$B1A_ROOT/outside/exclude";;
  esac;;
esac
"##).expect("script");
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).expect("chmod");
        child(
            &fixture,
            mode,
            &[
                ("PATH", bin.to_str().expect("path")),
                ("GIT_B1A_MARKER", "must_be_removed"),
            ],
        );
    }
    #[test]
    fn synthetic_git_a9_lookup_environment_has_no_inherited_git_keys() {
        fake_fixture("scrub");
    }
    #[test]
    fn synthetic_git_a14_invalid_git_path_record() {
        fake_fixture("invalid");
    }
    #[test]
    fn synthetic_git_a14_outside_git_directory() {
        fake_fixture("outside");
    }
    #[test]
    fn synthetic_git_a14_cleanup_unconfirmed() {
        fake_fixture("cleanup");
    }
    #[test]
    fn synthetic_git_a14_empty_record() {
        fake_fixture("empty");
    }
    #[test]
    fn synthetic_git_a14_nul_record() {
        fake_fixture("nul");
    }
    #[test]
    fn synthetic_git_a14_multiple_records() {
        fake_fixture("multiple");
    }
    #[test]
    fn synthetic_git_a14_common_directory_identity_failure() {
        fake_fixture("missing_common");
    }
    #[test]
    fn synthetic_git_a14_sibling_prefix_target() {
        fake_fixture("sibling");
    }
    #[test]
    fn synthetic_git_a14_wrong_target_inside_common_directory() {
        fake_fixture("wrong_target");
    }
}

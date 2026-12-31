//! The review copy is the commit: nothing a repository's attributes, settings or replace
//! refs say can drop, change or swap a file.

#[path = "review_copy_fakes.rs"]
mod review_copy_fakes;

#[cfg(target_os = "linux")]
use review_copy_fakes::*;
#[cfg(target_os = "linux")]
use std::os::unix::ffi::OsStrExt;
#[cfg(target_os = "linux")]
use std::path::{Path, PathBuf};
#[cfg(target_os = "linux")]
use std::sync::Arc;
#[cfg(target_os = "linux")]
use wefton_review::review_copy::archive_copy::review_copies_with_git;
#[cfg(target_os = "linux")]
use wefton_review::review_copy::{ReviewCopy, create_review_copy};

#[cfg(target_os = "linux")]
fn run(work: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .current_dir(work)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(args)
        .output()
        .expect("git");
    assert!(out.status.success(), "{args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[cfg(target_os = "linux")]
fn copy_of(
    data: &Path,
    work: &Path,
) -> Result<ReviewCopy, wefton_foundation::core_error::WeftonError> {
    let copies = review_copies_with_git(
        make_state(),
        "test-project".into(),
        Arc::new(FakeClock),
        Arc::new(wefton_process::worktree_git::GitRunAdapter),
    );
    create_review_copy(
        &copies,
        &mkreq_bare(data, work, "task_exact", "agent_r", 1, 1 << 30),
    )
}

#[cfg(target_os = "linux")]
fn repository() -> (FreshDir, PathBuf, PathBuf) {
    let (base, data, work) = setup_tree(&[]);
    std::fs::create_dir_all(&data).expect("data");
    std::fs::create_dir_all(&work).expect("work");
    ensure_git_repo(&work);
    (base, data, work)
}

#[cfg(target_os = "linux")]
#[test]
fn nothing_the_repository_says_can_drop_or_change_a_file_of_the_copy() {
    use std::os::unix::fs::PermissionsExt;
    let (base, data, work) = repository();
    let files: [(&str, &[u8]); 8] = [
        ("evil.sh", b"rm everything\n"),
        ("subst.txt", b"$Format:%H$\n"),
        ("crlf.txt", b"one\ntwo\n"),
        ("filtered.txt", b"as stored\n"),
        ("info.txt", b"info\n"),
        ("global.txt", b"global\n"),
        ("run.sh", b"#!/bin/sh\n"),
        ("new\nline.txt", b"newline in the name\n"),
    ];
    for (name, content) in files {
        std::fs::write(work.join(name), content).expect("file");
    }
    std::fs::set_permissions(work.join("run.sh"), std::fs::Permissions::from_mode(0o755))
        .expect("executable");
    std::os::unix::fs::symlink("evil.sh", work.join("link")).expect("link");
    std::fs::write(
        work.join(".gitattributes"),
        "evil.sh export-ignore\nsubst.txt export-subst\ncrlf.txt text eol=crlf\nfiltered.txt filter=x\n",
    )
    .expect("attributes");
    run(&work, &["add", "-A"]);
    run(&work, &["commit", "-qm", "start"]);
    let head = run(&work, &["rev-parse", "HEAD"]);
    let submodule = format!("160000,{head},vendor/sub");
    run(&work, &["update-index", "--add", "--cacheinfo", &submodule]);
    run(&work, &["commit", "-qm", "submodule"]);
    // What only this folder says: attributes, a settings file, a filter, a replace ref.
    std::fs::write(
        work.join(".git/info/attributes"),
        "info.txt export-ignore\n",
    )
    .expect("info");
    let global = base.join("attributes");
    std::fs::write(&global, "global.txt export-ignore\n").expect("global");
    run(
        &work,
        &["config", "core.attributesFile", global.to_str().unwrap()],
    );
    run(&work, &["config", "core.autocrlf", "true"]);
    run(&work, &["config", "filter.x.smudge", "echo smudged"]);
    let stored = run(&work, &["rev-parse", "HEAD:evil.sh"]);
    let other = run(&work, &["rev-parse", "HEAD:info.txt"]);
    run(&work, &["replace", &stored, &other]);

    let copy = copy_of(&data, &work).expect("copy");
    for (name, content) in files {
        assert_eq!(
            std::fs::read(copy.dir.join(name)).expect(name),
            content,
            "{name:?}"
        );
    }
    assert_eq!(
        std::fs::read_link(copy.dir.join("link")).expect("link"),
        Path::new("evil.sh")
    );
    assert!(copy.dir.join("vendor/sub").is_dir());
    let mode = |name: &str| {
        std::fs::metadata(copy.dir.join(name))
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777
    };
    assert_eq!((mode("run.sh"), mode("evil.sh")), (0o700, 0o600));
}

#[cfg(target_os = "linux")]
#[test]
fn a_name_the_copy_cannot_hold_refuses_the_review_by_name() {
    let (_base, data, work) = repository();
    let name = std::ffi::OsStr::from_bytes(b"bad\xff.txt");
    std::fs::write(work.join(name), "x\n").expect("file");
    run(&work, &["add", "-A"]);
    run(&work, &["commit", "-qm", "start"]);
    let error = copy_of(&data, &work).expect_err("refused");
    assert!(error.message.contains("bad\u{fffd}.txt"), "{error:?}");
    assert!(
        std::fs::read_dir(data.join("review-copies"))
            .map(|mut rows| rows.next().is_none())
            .unwrap_or(true)
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_change_of_a_file_an_attribute_calls_binary_is_still_shown() {
    let (_base, _data, work) = repository();
    std::fs::write(work.join(".gitattributes"), "a.sh -diff\n").expect("attributes");
    std::fs::write(work.join("a.sh"), "echo good\n").expect("base");
    run(&work, &["add", "-A"]);
    run(&work, &["commit", "-qm", "base"]);
    std::fs::write(work.join("a.sh"), "echo evil\n").expect("tip");
    run(&work, &["commit", "-qam", "tip"]);
    let patch = run(
        &work,
        &wefton_review::review_copy::instructions::diff_args("HEAD~1", "HEAD"),
    );
    assert!(patch.contains("+echo evil"), "{patch}");
}

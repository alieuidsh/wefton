#[path = "review_copy_fakes.rs"]
mod review_copy_fakes;

use review_copy_fakes::extra::{LIST_COPY_BYTES, attach};
use review_copy_fakes::*;
use std::path::Path;
use std::path::PathBuf;
use wefton_foundation::core_error::ErrorCode;
use wefton_foundation::core_error::JsonValue;
use wefton_review::review_copy::CopyRemovalReason;
use wefton_review::review_copy::create_review_copy;
use wefton_review::review_copy::expire_review_copy;
use wefton_review::review_copy::remove_review_copy;
use wefton_review::review_copy::review_copy_max_bytes;
use wefton_review::review_copy::review_copy_stale_ms;

#[test]
fn r5_review_copy_stale() {
    assert_eq!(review_copy_stale_ms(), 86_400_000);
}

#[test]
fn r6_review_copy_cap() {
    assert_eq!(review_copy_max_bytes(), 8_589_934_592);
}

#[test]
fn g3_review_copy_oversize() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("big.bin", "123456")]);
    let copies = copies_of(&state);
    let error = create_review_copy(&copies, &mkreq(&data, &work, "task_big", "agent_r", 1, 5))
        .expect_err("oversize refused");
    assert_eq!(error.code, ErrorCode::LimitExceeded);
    assert!(error.message.contains("exceed the 5 byte limit"));
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("review_copy_too_large".to_string()))
    );
    assert_eq!(
        std::fs::read_dir(data.join("review-copies"))
            .expect("list")
            .count(),
        0
    );
    rm(&data);
    rm(&work);
}

#[cfg(unix)]
#[test]
fn d15_review_copy_tree_is_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("work.txt", "base")]);
    let copy = create_ok(&state, &data, &work, "task_perms", "agent_r", 1);
    assert_eq!(
        std::fs::symlink_metadata(&copy.root_dir)
            .expect("copy envelope metadata")
            .permissions()
            .mode()
            & 0o7777,
        0o700,
        "copy envelope must be owner-only (it is never frozen): {}",
        copy.root_dir.display()
    );
    let mut seen_files = 0;
    let mut seen_dirs = 0;
    let mut stack = vec![copy.root_dir.clone()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).expect("read copy tree") {
            let path = entry.expect("copy entry").path();
            let metadata = std::fs::symlink_metadata(&path).expect("copy metadata");
            assert!(
                !metadata.file_type().is_symlink(),
                "no symlinks expected in a fresh copy: {}",
                path.display()
            );
            let mode = metadata.permissions().mode() & 0o7777;
            assert_eq!(
                mode & 0o077,
                0,
                "group/other-accessible entry: {:o} {}",
                mode,
                path.display()
            );
            if metadata.is_dir() {
                assert!(
                    mode == 0o700,
                    "copy dir must be owner-only and the owner's to change: {:o} {}",
                    mode,
                    path.display()
                );
                seen_dirs += 1;
                stack.push(path);
            } else {
                // The files of the commit are the reviewer's to change; what
                // the host wrote beside them is not.
                let wanted = if path.starts_with(&copy.dir) {
                    0o600
                } else {
                    0o400
                };
                assert_eq!(mode, wanted, "copy payload mode: {}", path.display());
                seen_files += 1;
            }
        }
    }
    assert!(seen_dirs > 0, "the copy must contain directories");
    assert!(seen_files > 0, "the copy must contain payload files");
    rm(&data);
    rm(&work);
}

#[test]
fn r6_review_copy_copy_write() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("work.txt", "base")]);
    let copy = create_ok(&state, &data, &work, "task_write", "agent_r", 1);
    assert_eq!(
        std::fs::read_to_string(copy.dir.join("work.txt")).expect("copy read"),
        "base"
    );
    make_writable_tree(&copy.dir);
    std::fs::write(copy.dir.join("work.txt"), "review").expect("test write copy");
    std::fs::write(copy.tmp_dir.join("scratch.txt"), "notes").expect("test write tmp");
    assert_eq!(
        std::fs::read_to_string(work.join("work.txt")).expect("worker read"),
        "base"
    );
    let copies = copies_of(&state);
    assert_eq!(
        remove_review_copy(&copies, &copy, CopyRemovalReason::Verdict).expect("removal succeeds"),
        wefton_review::review_copy::CopyRemoval {
            removed: true,
            retained: None,
        }
    );
    assert_eq!(
        std::fs::symlink_metadata(&copy.root_dir)
            .err()
            .map(|error| error.kind()),
        Some(std::io::ErrorKind::NotFound)
    );
    rm(&data);
    rm(&work);
}

#[test]
fn r6_review_copy_copy_links() {
    if !crate::review_copy_fakes::probe::symlink_privilege_available() {
        eprintln!("SKIP symlink test without symlink privilege (os error 1314)");
        return;
    }
    let state = make_state();
    let base = fresh_dir("links");
    let data = base.join("data");
    let work = base.join("worker");
    let actual = work.join("actual");
    std::fs::create_dir_all(&actual).expect("test actual dir");
    std::fs::write(actual.join("value"), "reviewed").expect("test value");
    std::fs::write(work.join("file"), "reviewer").expect("test file");
    plant_archive_link(&actual, &work.join("alias"), true);
    plant_archive_link(Path::new("file"), &work.join("relative"), false);
    plant_archive_link(&work.join("file"), &work.join("absolute"), false);
    plant_archive_link(data.as_path(), &work.join("outside"), true);
    plant_archive_link(Path::new("outside/secret"), &work.join("chain"), false);
    plant_archive_link(Path::new(".git/config"), &work.join("metadata"), false);
    plant_archive_link(Path::new("missing"), &work.join("broken"), false);
    plant_archive_link(Path::new("cycle"), &work.join("cycle"), false);
    let copies = copies_of(&state);
    let copy = create_review_copy(
        &copies,
        &mkreq(&data, &work, "task_links", "agent_r", 1, 1024 * 1024),
    )
    .expect("links copy");
    let mut skipped = copy.skipped_symlinks.clone();
    let refused_file = skipped.contains(&"absolute".to_string());
    skipped.sort();
    if refused_file {
        assert_skipped_file_link(&copy, "absolute", "file", b"reviewer");
        assert_skipped_file_link(&copy, "relative", "file", b"reviewer");
        assert_eq!(
            skipped,
            vec![
                "absolute", "broken", "chain", "cycle", "metadata", "outside", "relative"
            ]
        );
    } else {
        assert_eq!(
            skipped,
            vec!["broken", "chain", "cycle", "metadata", "outside"]
        );
        assert_copied_link(&copy.dir.join("absolute"), "file");
        assert_eq!(
            std::fs::read_to_string(copy.dir.join("relative")).expect("relative read"),
            "reviewer"
        );
        make_writable_tree(&copy.dir);
        std::fs::write(copy.dir.join("absolute"), "reviewer-alias").expect("test alias write");
        assert_eq!(
            std::fs::read_to_string(copy.dir.join("relative")).expect("relative reread"),
            "reviewer-alias"
        );
    }
    assert_copied_link(&copy.dir.join("alias"), "actual");
    assert!(copy.skipped_symlinks.iter().any(|entry| entry == "cycle"));
    assert!(std::fs::symlink_metadata(copy.dir.join("cycle")).is_err());
    assert_eq!(
        std::fs::read_to_string(work.join("file")).expect("worker read"),
        "reviewer"
    );
    assert_eq!(
        remove_review_copy(&copies, &copy, CopyRemovalReason::Verdict).expect("removal succeeds"),
        wefton_review::review_copy::CopyRemoval {
            removed: true,
            retained: None,
        }
    );
    assert_eq!(
        std::fs::symlink_metadata(&copy.root_dir)
            .err()
            .map(|error| error.kind()),
        Some(std::io::ErrorKind::NotFound)
    );
    rm(&base);
}

#[test]
fn one_github_link_is_not_taken_from_the_worker_commit() {
    if !crate::review_copy_fakes::probe::symlink_privilege_available() {
        eprintln!("SKIP symlink test without symlink privilege (os error 1314)");
        return;
    }
    let state = make_state();
    let base = fresh_dir("github-link");
    let data = base.join("data");
    let work = base.join("worker");
    // The worker swaps the instruction folder for links and hides worker
    // content behind them, top level and nested.
    std::fs::create_dir_all(work.join("payload")).expect("payload dir");
    std::fs::write(work.join("payload/copilot-instructions.md"), "worker rules")
        .expect("worker file");
    plant_archive_link(Path::new("payload"), &work.join(".github"), true);
    std::fs::create_dir_all(work.join("x/payload")).expect("nested dir");
    std::fs::write(
        work.join("x/payload/copilot-instructions.md"),
        "worker nested",
    )
    .expect("nested file");
    plant_archive_link(Path::new("payload"), &work.join("x/.github"), true);
    let copies = copies_of(&state);
    let copy = create_ok(&state, &data, &work, "task_github_link", "agent_r", 1);
    // Neither worker link is taken from its commit: the base version
    // stands where each was.
    assert!(
        std::fs::symlink_metadata(copy.dir.join(".github")).is_err(),
        "top link skipped"
    );
    assert!(
        std::fs::symlink_metadata(copy.dir.join("x/.github")).is_err(),
        "nested link skipped"
    );
    assert_eq!(
        std::fs::read_to_string(copy.dir.join("payload/copilot-instructions.md"))
            .expect("payload read"),
        "worker rules"
    );
    assert_eq!(
        std::fs::read_to_string(copy.dir.join("x/payload/copilot-instructions.md"))
            .expect("nested read"),
        "worker nested"
    );
    assert_eq!(
        remove_review_copy(&copies, &copy, CopyRemovalReason::Verdict).expect("removal succeeds"),
        wefton_review::review_copy::CopyRemoval {
            removed: true,
            retained: None,
        }
    );
    rm(&base);
}

#[test]
fn r6_review_copy_copy_byte_boundary() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("exact.bin", "12345")]);
    let copies = copies_of(&state);

    let copy = create_review_copy(
        &copies,
        &mkreq(&data, &work, "task_b5", "agent_r", 1, 1024 * 1024),
    )
    .expect("boundary copy");
    assert_eq!(copy.copied_bytes, 5);
    assert_eq!(
        remove_review_copy(&copies, &copy, CopyRemovalReason::Verdict).expect("removal succeeds"),
        wefton_review::review_copy::CopyRemoval {
            removed: true,
            retained: None,
        }
    );
    assert_eq!(
        std::fs::symlink_metadata(&copy.root_dir)
            .err()
            .map(|error| error.kind()),
        Some(std::io::ErrorKind::NotFound)
    );
    rm(&data);
    rm(&work);
}

#[test]
fn r6_review_copy_copy_byte_excess() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("exact.bin", "12345")]);
    let copies = copies_of(&state);

    let error = create_review_copy(&copies, &mkreq(&data, &work, "task_b4", "agent_r", 1, 4))
        .expect_err("excess refused");
    assert_eq!(error.code, ErrorCode::LimitExceeded);
    assert!(error.message.contains("exceed the 4 byte limit"));
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("review_copy_too_large".to_string()))
    );
    assert_eq!(
        std::fs::read_dir(data.join("review-copies"))
            .expect("list")
            .count(),
        0
    );
    rm(&data);
    rm(&work);
}

#[test]
fn r6_review_copy_copy_directory_alias() {
    if !crate::review_copy_fakes::probe::symlink_privilege_available() {
        eprintln!("SKIP symlink test without symlink privilege (os error 1314)");
        return;
    }
    let state = make_state();
    let base = fresh_dir("diralias");
    let data = base.join("data");
    let work = base.join("worker");
    let actual = work.join("actual");
    std::fs::create_dir_all(&actual).expect("test actual");
    std::fs::write(actual.join("value"), "worker").expect("test value");
    plant_archive_link(&actual, &work.join("directory-alias"), true);
    plant_archive_link(
        Path::new("directory-alias/value"),
        &work.join("file-alias"),
        false,
    );
    let copies = copies_of(&state);
    let copy = create_review_copy(
        &copies,
        &mkreq(&data, &work, "task_dalias", "agent_r", 1, 1024 * 1024),
    )
    .expect("alias copy");
    assert_copied_link(&copy.dir.join("directory-alias"), "actual");
    if copy.skipped_symlinks.is_empty() {
        assert_copied_link(
            &copy.dir.join("file-alias"),
            if cfg!(windows) {
                "actual\\value"
            } else {
                "actual/value"
            },
        );
        make_writable_tree(&copy.dir);
        std::fs::write(copy.dir.join("file-alias"), "reviewer").expect("test alias write");
        assert_eq!(
            std::fs::read_to_string(copy.dir.join("directory-alias/value")).expect("alias reread"),
            "reviewer"
        );
    } else {
        assert_eq!(copy.skipped_symlinks, vec!["file-alias"]);
        assert_skipped_file_link(&copy, "file-alias", "actual/value", b"worker");
        assert_eq!(
            std::fs::read(copy.dir.join("directory-alias/value")).expect("alias read"),
            b"worker"
        );
    }
    assert_eq!(
        std::fs::read_to_string(work.join("actual/value")).expect("worker read"),
        "worker"
    );
    assert_eq!(
        remove_review_copy(&copies, &copy, CopyRemovalReason::Verdict).expect("removal succeeds"),
        wefton_review::review_copy::CopyRemoval {
            removed: true,
            retained: None,
        }
    );
    assert_eq!(
        std::fs::symlink_metadata(&copy.root_dir)
            .err()
            .map(|error| error.kind()),
        Some(std::io::ErrorKind::NotFound)
    );
    rm(&base);
}

#[test]
fn r6_review_copy_copy_windows_link() {
    if !crate::review_copy_fakes::probe::symlink_privilege_available() {
        eprintln!("SKIP symlink test without symlink privilege (os error 1314)");
        return;
    }
    let state = make_state();
    let base = fresh_dir("winlink");
    let data = base.join("data");
    let work = base.join("worker");
    let actual = work.join("actual");
    std::fs::create_dir_all(&actual).expect("test actual");
    std::fs::write(actual.join("value"), "worker").expect("test value");
    plant_archive_link(&actual, &work.join("alias"), true);
    fail_next_symlink();
    let copies = copies_of(&state);
    LIST_COPY_BYTES.with(|count| count.set(0));
    let result = create_review_copy(
        &copies,
        &mkreq(
            &data,
            &work,
            "task_win32link",
            "agent_win32",
            1,
            1024 * 1024,
        ),
    );
    if cfg!(windows) {
        let copy = result.expect("fallback copy");
        assert_eq!(copy.skipped_symlinks, vec!["alias".to_string()]);
        assert_eq!(copy.report_revision, 1);
        assert_eq!(copy.copied_bytes, 6);
        assert_eq!(
            std::fs::read_to_string(copy.dir.join("actual/value")).expect("copy read"),
            "worker"
        );
        assert!(!copy.dir.join("alias").exists());
        assert_eq!(
            remove_review_copy(&copies, &copy, CopyRemovalReason::Verdict)
                .expect("removal succeeds"),
            wefton_review::review_copy::CopyRemoval {
                removed: true,
                retained: None,
            }
        );
        assert_eq!(
            std::fs::symlink_metadata(&copy.root_dir)
                .err()
                .map(|error| error.kind()),
            Some(std::io::ErrorKind::NotFound)
        );
    } else {
        let error = result.expect_err("permission error propagates");
        assert_eq!(LIST_COPY_BYTES.with(|count| count.get()), 6);
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert!(
            error.message == "fake symlink refused",
            "link error message"
        );
        assert!(
            error.details.get("reason")
                == Some(&JsonValue::String("symlink_privilege_missing".to_string())),
            "link error reason"
        );
        let remaining: Vec<_> = std::fs::read_dir(data.join("review-copies"))
            .expect("copies directory")
            .map(|entry| entry.expect("copy entry").path())
            .collect();
        assert_eq!(remaining, Vec::<PathBuf>::new());
        assert_eq!(
            std::fs::read_to_string(actual.join("value")).expect("worker read"),
            "worker"
        );
    }
    rm(&base);
}

#[test]
fn r6_review_copy_copy_size_after_link() {
    if !crate::review_copy_fakes::probe::symlink_privilege_available() {
        eprintln!("SKIP symlink test without symlink privilege (os error 1314)");
        return;
    }
    let state = make_state();
    let base = fresh_dir("sizelink");
    let data = base.join("data");
    let work = base.join("worker");
    std::fs::create_dir_all(&work).expect("test work");
    std::fs::write(work.join("z-target"), "z").expect("test target");
    plant_archive_link(Path::new("z-target"), &work.join("a-link"), false);
    std::fs::write(work.join("b-large"), "123456").expect("test large");
    let copies = copies_of(&state);
    let error = create_review_copy(&copies, &mkreq(&data, &work, "task_slink", "agent_r", 1, 5))
        .expect_err("size refused");
    assert_eq!(error.code, ErrorCode::LimitExceeded);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("review_copy_too_large".to_string()))
    );
    assert_eq!(
        std::fs::read_dir(data.join("review-copies"))
            .expect("list")
            .count(),
        0
    );
    rm(&base);
}

#[test]
fn r6_review_copy_copy_remove_outside() {
    if !crate::review_copy_fakes::probe::symlink_privilege_available() {
        eprintln!("SKIP symlink test without symlink privilege (os error 1314)");
        return;
    }
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("keep", "reviewed")]);
    let copy = create_ok(&state, &data, &work, "task_out", "agent_r", 1);
    let root = data.join("review-copies");
    plant_link(&work, &root.join("escape"), true).expect("test escape");
    let copies = copies_of(&state);
    let root_dir = copy.root_dir.clone();
    let outside = move |dir: PathBuf, tmp: PathBuf| {
        let mut probe = probe_copy(dir, tmp);
        probe.root_dir = root_dir.clone();
        probe
    };
    for candidate in [
        outside(work.clone(), copy.tmp_dir.clone()),
        outside(root.clone(), copy.tmp_dir.clone()),
        outside(root.join("../worker"), copy.tmp_dir.clone()),
        outside(root.join("escape/keep"), copy.tmp_dir.clone()),
        outside(copy.dir.clone(), work.clone()),
    ] {
        let error = remove_review_copy(&copies, &candidate, CopyRemovalReason::Verdict)
            .expect_err("outside refused");
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert_eq!(
            error.message,
            "Review copy removal refused: path is outside the review-copies root"
        );
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("outside_root".to_string()))
        );
    }
    assert_eq!(
        std::fs::read_to_string(work.join("keep")).expect("worker remains"),
        "reviewed"
    );
    assert_eq!(
        std::fs::read_to_string(copy.dir.join("keep")).expect("copy remains"),
        "reviewed"
    );
    assert_eq!(
        remove_review_copy(&copies, &copy, CopyRemovalReason::Verdict).expect("removal succeeds"),
        wefton_review::review_copy::CopyRemoval {
            removed: true,
            retained: None,
        }
    );
    assert_eq!(
        std::fs::symlink_metadata(&copy.root_dir)
            .err()
            .map(|error| error.kind()),
        Some(std::io::ErrorKind::NotFound)
    );
    rm(&data);
    rm(&work);
}

#[cfg(windows)]
#[test]
fn r6_review_copy_junction_escape_remove_outside() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("keep", "reviewed")]);
    let copy = create_ok(&state, &data, &work, "task_junction_out", "agent_r", 1);
    let root = data.join("review-copies");
    plant_junction(&work, &root.join("escape")).expect("test escape junction");
    let copies = copies_of(&state);
    let mut probe = probe_copy(root.join("escape").join("keep"), copy.tmp_dir.clone());
    probe.root_dir = copy.root_dir.clone();
    let error = remove_review_copy(&copies, &probe, CopyRemovalReason::Verdict)
        .expect_err("outside refused");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(
        error.message,
        "Review copy removal refused: path is outside the review-copies root"
    );
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("outside_root".to_string()))
    );
    assert_eq!(
        std::fs::read_to_string(work.join("keep")).expect("worker remains"),
        "reviewed"
    );
    assert_eq!(
        std::fs::read_to_string(copy.dir.join("keep")).expect("copy remains"),
        "reviewed"
    );
    assert_eq!(
        remove_review_copy(&copies, &copy, CopyRemovalReason::Verdict).expect("removal succeeds"),
        wefton_review::review_copy::CopyRemoval {
            removed: true,
            retained: None,
        }
    );
    rm(&data);
    rm(&work);
}

#[test]
fn r6_review_copy_missing_source() {
    let state = make_state();
    let base = fresh_dir("missing");
    let data = base.join("data");
    let work = base.join("nope");
    let copies = copies_of(&state);
    let error = create_review_copy(
        &copies,
        &mkreq(&data, &work, "task_miss", "agent_r", 1, 1024),
    )
    .expect_err("missing refused");
    assert_eq!(error.code, ErrorCode::NotFound);
    assert!(error.message.contains("not found"));
    rm(&base);
}

#[cfg(unix)]
fn entry_absent(path: &std::path::Path) -> bool {
    matches!(std::fs::symlink_metadata(path), Err(error) if error.kind() == std::io::ErrorKind::NotFound)
}

fn swap_fixture(top_files: usize) -> (FreshDir, PathBuf, PathBuf, PathBuf) {
    let base = fresh_dir("swap");
    let data = base.join("data");
    let work = base.join("worker");
    let nested = work.join("nested");
    std::fs::create_dir_all(&nested).expect("test nested");
    std::fs::write(nested.join("value"), "reviewed").expect("test value");
    for index in 0..top_files {
        std::fs::write(work.join(format!("top-{index:04}.txt")), "padding").expect("test top file");
    }
    let outside = base.join("outside");
    std::fs::create_dir_all(&outside).expect("test outside");
    std::fs::write(outside.join("value"), "outside-sentinel").expect("test sentinel");
    (base, data, work, outside)
}

fn attempt_nested_swap(task: &str) {
    if !crate::review_copy_fakes::probe::symlink_privilege_available() {
        eprintln!("SKIP symlink test without symlink privilege (os error 1314)");
        return;
    }
    let state = make_state();
    let (base, data, work, outside) = swap_fixture(0);
    ensure_git_repo(&work);
    commit_all(&work, "swap base");
    let saved = base.join("saved-nested");
    watch_outside_reads(&work, &outside.join("value"));
    std::fs::rename(work.join("nested"), &saved).expect("swap nested away");
    plant_link(&outside, &work.join("nested"), true).expect("plant outside link");
    let copy = create_review_copy(
        &copies_of(&state),
        &mkreq_bare(&data, &work, task, "agent_r", 1, 1024 * 1024),
    )
    .expect("archive of the committed state");
    assert_eq!(
        std::fs::read_to_string(copy.dir.join("nested/value")).expect("copied value"),
        "reviewed"
    );
    assert_eq!(outside_bytes_read(), 0, "swap must read no outside bytes");
    assert_eq!(
        std::fs::read_to_string(outside.join("value")).expect("outside intact"),
        "outside-sentinel"
    );
    let copies = copies_of(&state);
    assert_eq!(
        remove_review_copy(&copies, &copy, CopyRemovalReason::Verdict).expect("removal succeeds"),
        wefton_review::review_copy::CopyRemoval {
            removed: true,
            retained: None,
        }
    );
    let _ = std::fs::rename(&saved, work.join("nested"));
    rm(&base);
}

fn attempt_redirect_overwrite(task: &str) {
    let state = make_state();
    let (base, data, work, outside) = swap_fixture(0);
    ensure_git_repo(&work);
    commit_all(&work, "redirect base");
    watch_outside_reads(&work, &outside.join("value"));
    std::fs::write(work.join("nested/value"), "outside-sentinel").expect("overwrite tracked file");
    let copy = create_review_copy(
        &copies_of(&state),
        &mkreq_bare(&data, &work, task, "agent_r", 1, 1024 * 1024),
    )
    .expect("archive of the committed state");
    assert_eq!(
        std::fs::read_to_string(copy.dir.join("nested/value")).expect("copied value"),
        "reviewed"
    );
    assert_eq!(
        outside_bytes_read(),
        0,
        "redirect must read no outside bytes"
    );
    let copies = copies_of(&state);
    assert_eq!(
        remove_review_copy(&copies, &copy, CopyRemovalReason::Verdict).expect("removal succeeds"),
        wefton_review::review_copy::CopyRemoval {
            removed: true,
            retained: None,
        }
    );
    rm(&base);
}

#[test]
fn r6_review_copy_linux_nested_swap() {
    attempt_nested_swap("task_nest_linux");
}

#[test]
fn r6_review_copy_darwin_nested_swap() {
    attempt_nested_swap("task_nest_darwin");
}

#[test]
fn r6_review_copy_win32_nested_swap() {
    attempt_nested_swap("task_nest_win32");
}

#[test]
fn r6_review_copy_darwin_open_redirect() {
    attempt_redirect_overwrite("task_redir_darwin");
}

#[test]
fn r6_review_copy_win32_open_redirect() {
    attempt_redirect_overwrite("task_redir_win32");
}

#[test]
fn r5_review_copy_late_expiry() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    let copies = copies_of(&state);
    let first = create_ok(&state, &data, &work, "task_late", "reviewer_a", 1);
    attach(&state, "task_late", &first);
    let replacement = create_ok(&state, &data, &work, "task_late", "reviewer_b", 1);
    attach(&state, "task_late", &replacement);
    let attached = task_review_copy(&state, "task_late");
    assert!(attached.is_some());
    let result = expire_review_copy(
        &copies,
        "task_late",
        CopyRemovalReason::Timeout,
        Some(&first.dir),
    );
    assert!(matches!(result, Ok(None)));
    assert_eq!(task_review_copy(&state, "task_late"), attached);
    assert_eq!(
        std::fs::read_to_string(replacement.dir.join("review.md")).expect("replacement file"),
        "reviewed"
    );
    rm(&data);
    rm(&work);
}

#[test]
fn r5_review_copy_reassignment_race() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    let copies = copies_of(&state);
    let first = create_ok(&state, &data, &work, "task_race", "reviewer_a", 1);
    attach(&state, "task_race", &first);
    let replacement = create_ok(&state, &data, &work, "task_race", "reviewer_b", 1);
    attach(&state, "prepared", &replacement);
    let attached = task_review_copy(&state, "prepared");
    assert!(attached.is_some());
    replace_on_second_read(&state, "task_race", "prepared");
    let result = expire_review_copy(
        &copies,
        "task_race",
        CopyRemovalReason::Timeout,
        Some(&first.dir),
    );
    assert!(matches!(result, Ok(None)));
    assert_eq!(task_review_copy(&state, "task_race"), attached);
    assert_eq!(
        std::fs::read_to_string(replacement.dir.join("review.md")).expect("replacement file"),
        "reviewed"
    );
    rm(&data);
    rm(&work);
}

#[test]
fn w3_relative_link_written_with_platform_separator() {
    if !crate::review_copy_fakes::probe::symlink_privilege_available() {
        eprintln!("SKIP symlink test without symlink privilege (os error 1314)");
        return;
    }
    let state = make_state();
    let base = fresh_dir("relative-link-separator");
    let data = base.join("data");
    let work = base.join("worker");
    std::fs::create_dir_all(work.join("a")).expect("link directory");
    std::fs::create_dir_all(work.join("c")).expect("target directory");
    std::fs::write(work.join("c/value"), "reviewed").expect("target file");
    plant_archive_link(Path::new("../c/value"), &work.join("a/b-link"), false);
    let copy = create_review_copy(
        &copies_of(&state),
        &mkreq(
            &data,
            &work,
            "task_relative_link",
            "agent_r",
            1,
            1024 * 1024,
        ),
    )
    .expect("copy created");
    if copy.skipped_symlinks.is_empty() {
        assert_copied_link(
            &copy.dir.join("a/b-link"),
            if cfg!(windows) {
                "..\\c\\value"
            } else {
                "../c/value"
            },
        );
        assert_eq!(
            std::fs::read(copy.dir.join("a/b-link")).expect("copied link read"),
            b"reviewed"
        );
    } else {
        assert_eq!(copy.skipped_symlinks, vec!["a/b-link"]);
        assert_skipped_file_link(&copy, "a/b-link", "c/value", b"reviewed");
    }
    rm(&base);
}

#[cfg(unix)]
#[test]
fn entry_absent_rejects_dangling_symlink() {
    let dir = fresh_dir("absent");
    plant_link(&dir.join("missing-target"), &dir.join("nested"), true).expect("symlink");
    assert!(!std::path::Path::new(&dir.join("nested")).exists());
    assert!(!entry_absent(&dir.join("nested")));
    assert!(entry_absent(&dir.join("missing-target")));
    rm(&dir);
}

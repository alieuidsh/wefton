use super::*;

struct TestPin;
impl PinnedEntry for TestPin {
    fn identity(&self) -> Option<wefton_state_ports::filesystem::EntryIdentity> {
        None
    }
    fn check(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn check_parents(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

#[test]
fn promote_lock_contention_and_linked_trees_resolve_through_the_record() {
    use std::process::Command;
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    let linked = dir.path().join("linked");
    std::fs::create_dir(&repo).unwrap();
    let run = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(&repo)
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "test")
            .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
            .env("GIT_COMMITTER_NAME", "test")
            .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    run(&["init", "-q"]);
    run(&["commit", "--allow-empty", "-qm", "initial"]);
    run(&["worktree", "add", "-qb", "linked", linked.to_str().unwrap()]);
    let git = Git {
        port: &wefton_process::worktree_git::GitRunAdapter,
        environment: Default::default(),
        repo: repo.clone(),
        verified: None,
        reopen_command: None,
    };
    let original = Repo {
        project_id: "proj_test".into(),
        main_ref: "refs/heads/main".into(),
        main_branch: "main".into(),
        path: repo,
        pin: Box::new(TestPin),
    };
    // Contention on one checkout: held, refused while held, free after drop.
    let held = take_promote_lock(&git, &original).unwrap();
    let same = Repo {
        project_id: "proj_test".into(),
        main_ref: "refs/heads/main".into(),
        main_branch: "main".into(),
        path: original.path.clone(),
        pin: Box::new(TestPin),
    };
    assert!(take_promote_lock(&git, &same).is_err());
    drop(held);
    assert!(take_promote_lock(&git, &same).is_ok());
    // A linked worktree resolves through the project's record value: the lock lookup
    // follows the worktree to the common folder instead of refusing.
    let other = Repo {
        project_id: "proj_test".into(),
        main_ref: "refs/heads/main".into(),
        main_branch: "main".into(),
        path: linked,
        pin: Box::new(TestPin),
    };
    let linked_lock =
        take_promote_lock(&git, &other).expect("linked trees resolve through the known folder");
    drop(linked_lock);
    assert!(take_promote_lock(&git, &other).is_ok());
}

const OLD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const NEW: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const WORKDIR: &str = "/tmp/wf13 測試 repo";

fn reason_of(error: &WeftonError) -> &str {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => reason,
        _ => panic!("missing reason: {}", error.message),
    }
}

#[test]
fn worktree_refusals_carry_stable_reasons_in_both_languages() {
    let dirty = worktree_dirty(WORKDIR);
    assert_eq!(reason_of(&dirty), "promote_worktree_dirty");
    assert!(dirty.message.contains("not clean"));
    assert!(dirty.message.contains("不是乾淨"));
    assert!(dirty.message.contains(WORKDIR));
    assert!(dirty.message.contains("then retry") && dirty.message.contains("後再重試"));
    let blocked = worktree_blocked(WORKDIR);
    assert_eq!(reason_of(&blocked), "promote_worktree_dirty");
    assert!(blocked.message.contains("in the way"));
    assert!(blocked.message.contains("擋住"));
    assert!(blocked.message.contains(WORKDIR));
    let collision = worktree_collision(WORKDIR, &["payload.txt".to_string()], 0);
    assert_eq!(reason_of(&collision), "promote_worktree_collision");
    assert!(collision.message.contains("would be overwritten"));
    assert!(collision.message.contains("會被快轉覆寫"));
    assert!(collision.message.contains("payload.txt"));
    assert!(collision.message.contains(WORKDIR));
    let overflow = worktree_collision(WORKDIR, &["a.txt".to_string()], 2);
    assert!(overflow.message.contains("(+2 more)"));
    assert!(overflow.message.contains("另有 2 個"));
    for busy in BUSY_STATES {
        let refused = worktree_busy(WORKDIR, busy);
        assert_eq!(reason_of(&refused), "promote_worktree_busy");
        assert!(refused.message.contains(busy.en));
        assert!(refused.message.contains(busy.zh));
        assert!(refused.message.contains(WORKDIR));
    }
    let ahead = worktree_diverged_ahead(WORKDIR, OLD, NEW, "main");
    assert_eq!(reason_of(&ahead), "promote_worktree_diverged");
    assert!(ahead.message.contains("merge --ff-only") && ahead.message.contains(NEW));
    assert!(ahead.message.contains("不一致"));
    let behind = worktree_diverged_behind(WORKDIR, OLD, NEW, "refs/heads/main", "main");
    assert_eq!(reason_of(&behind), "promote_worktree_diverged");
    assert!(behind.message.contains("reset --hard"));
    assert!(behind.message.contains("不一致"));
    let detached = worktree_commit_restore_failed(WORKDIR, OLD, NEW, "refs/heads/main", "main");
    assert_eq!(reason_of(&detached), "promote_worktree_failed");
    assert!(detached.message.contains("detached at") && detached.message.contains(NEW));
    assert!(detached.message.contains("已分離"));
    assert!(detached.message.contains(OLD) && detached.message.contains(WORKDIR));
    assert!(
        detached.message.contains("promotion NOT completed")
            && detached.message.contains("此次推進未完成")
    );
    assert!(
        detached
            .message
            .contains("checkout --no-overwrite-ignore --detach")
            && detached
                .message
                .contains("symbolic-ref HEAD refs/heads/main")
    );
}

#[test]
fn refusal_commands_never_interpolate_the_worktree_path() {
    let hostile = "/tmp/$(touch pwned) `id` \\";
    for message in [
        worktree_dirty(hostile).message,
        worktree_blocked(hostile).message,
        worktree_collision(hostile, &["payload.txt".to_string()], 0).message,
        worktree_busy(hostile, &BUSY_STATES[0]).message,
        worktree_diverged_ahead(hostile, OLD, NEW, "main").message,
        worktree_diverged_behind(hostile, OLD, NEW, "refs/heads/main", "main").message,
        worktree_commit_restore_failed(hostile, OLD, NEW, "refs/heads/main", "main").message,
        worktree_failure_message(OLD, Some(OLD), Some(false), hostile, "main"),
        worktree_failure_message(OLD, Some(NEW), Some(false), hostile, "main"),
    ] {
        assert!(
            !message.contains("git -C") && !message.contains("git -c"),
            "{message}"
        );
    }
    let ahead = worktree_diverged_ahead(hostile, OLD, NEW, "main").message;
    assert!(ahead.contains(&format!("git merge --ff-only {NEW}")));
    assert!(ahead.contains(hostile));
    let behind = worktree_diverged_behind(hostile, OLD, NEW, "refs/heads/main", "main").message;
    assert!(behind.contains("git reset --hard refs/heads/main"));
    let detached =
        worktree_commit_restore_failed(hostile, OLD, NEW, "refs/heads/main", "main").message;
    assert!(detached.contains(&format!(
        "git checkout --no-overwrite-ignore --detach {OLD}"
    )));
    assert!(detached.contains("git symbolic-ref HEAD refs/heads/main"));
    assert!(detached.contains(hostile));
    let failure = worktree_failure_message(OLD, Some(NEW), Some(false), hostile, "main");
    assert!(failure.contains("git status"));
}

#[test]
fn stale_ref_lock_names_recovery_in_both_languages() {
    let refused = stale_ref_lock_refusal("/repo/.git/refs/heads/main.lock", "main");
    assert_eq!(reason_of(&refused), "promote_main_moved");
    assert!(refused.message.contains("could not be locked"));
    assert!(refused.message.contains("無法鎖定"));
    assert!(refused.message.contains("refs/heads/main.lock"));
    assert!(refused.message.contains("/repo/.git/refs/heads/main.lock"));
    assert!(
        refused
            .message
            .contains("after confirming no Git process is running")
    );
    assert!(refused.message.contains("確認無 Git 處理程序執行後"));
    assert!(refused.message.contains("then retry") && refused.message.contains("然後重試"));
    assert!(
        !refused.message.contains("git -C") && !refused.message.contains("git -c"),
        "{}",
        refused.message
    );
    let custom = stale_ref_lock_refusal("/repo/.git/refs/heads/release/2.x.lock", "release/2.x");
    assert!(custom.message.contains("refs/heads/release/2.x.lock"));
    assert!(custom.message.contains("release/2.x"));
}

#[test]
fn worktree_failure_names_which_part_moved() {
    let same_clean = worktree_failure_message(OLD, Some(OLD), Some(true), WORKDIR, "main");
    assert!(same_clean.contains(OLD));
    assert!(same_clean.contains("unchanged") && same_clean.contains("未變動"));
    let same_dirty = worktree_failure_message(OLD, Some(OLD), Some(false), WORKDIR, "main");
    assert!(same_dirty.contains("files changed") && same_dirty.contains("檔案已變動"));
    let same_unknown = worktree_failure_message(OLD, Some(OLD), None, WORKDIR, "main");
    assert!(same_unknown.contains("could not be confirmed"));
    assert!(same_unknown.contains("NOT completed") && same_unknown.contains("未完成"));
    let moved_clean = worktree_failure_message(OLD, Some(NEW), Some(true), WORKDIR, "main");
    assert!(moved_clean.contains(NEW) && moved_clean.contains("NOT completed"));
    assert!(moved_clean.contains("未完成"));
    assert!(!moved_clean.contains("unchanged") && !moved_clean.contains("未變動"));
    let moved_dirty = worktree_failure_message(OLD, Some(NEW), Some(false), WORKDIR, "main");
    assert!(moved_dirty.contains(NEW) && moved_dirty.contains("files changed"));
    assert!(moved_dirty.contains("NOT completed"));
    let moved_unknown = worktree_failure_message(OLD, Some(NEW), None, WORKDIR, "main");
    assert!(moved_unknown.contains(NEW) && moved_unknown.contains("could not be confirmed"));
    assert!(moved_unknown.contains("NOT completed"));
    let unknown = worktree_failure_message(OLD, None, Some(false), WORKDIR, "main");
    assert!(unknown.contains("could not be confirmed"));
    assert!(unknown.contains("NOT completed") && unknown.contains("未完成"));
    let failed = worktree_failed(OLD, Some(NEW), Some(true), WORKDIR, "main");
    assert_eq!(reason_of(&failed), "promote_worktree_failed");
}

#[test]
fn porcelain_z_parses_status_kinds_and_rejects_garbage() {
    assert_eq!(parse_porcelain_z(b""), Some((vec![], vec![])));
    assert_eq!(parse_porcelain_z(b"\0"), Some((vec![], vec![])));
    let (dirty, untracked) = parse_porcelain_z(b"?? notes/todo.txt\0").unwrap();
    assert!(dirty.is_empty());
    assert_eq!(untracked, vec![b"notes/todo.txt".to_vec()]);
    let (dirty, untracked) = parse_porcelain_z(b"M  kept.txt\0").unwrap();
    assert_eq!(dirty, vec![b"kept.txt".to_vec()]);
    assert!(untracked.is_empty());
    let (dirty, untracked) = parse_porcelain_z(b"R  new.txt\0old.txt\0?? stray.txt\0").unwrap();
    assert_eq!(dirty, vec![b"new.txt".to_vec()]);
    assert_eq!(untracked, vec![b"stray.txt".to_vec()]);
    let (dirty, _) = parse_porcelain_z(b"UU both.txt\0").unwrap();
    assert_eq!(dirty, vec![b"both.txt".to_vec()]);
    let (dirty, untracked) = parse_porcelain_z(b"!! payload.txt\0").unwrap();
    assert!(dirty.is_empty());
    assert_eq!(untracked, vec![b"payload.txt".to_vec()]);
    let (dirty, untracked) = parse_porcelain_z(b"!! build/\0").unwrap();
    assert!(dirty.is_empty());
    assert_eq!(untracked, vec![b"build".to_vec()]);
    assert_eq!(parse_porcelain_z(b"bogus\0"), None);
    assert_eq!(parse_porcelain_z(b"?? \0"), None);
    assert_eq!(parse_porcelain_z(b"!! \0"), None);
}

#[test]
fn scrubbed_paths_keep_printable_bounded_entries_only() {
    let (kept, extra) = scrub_paths(&[b"payload.txt".to_vec(), b"\xff\xfe".to_vec()], 8);
    assert_eq!(kept, vec!["payload.txt".to_string()]);
    assert_eq!(extra, 1);
    let (kept, extra) = scrub_paths(&[b"a.txt".to_vec(), b"b.txt".to_vec()], 1);
    assert_eq!(kept, vec!["a.txt".to_string()]);
    assert_eq!(extra, 1);
    let (kept, extra) = scrub_paths(&[b"has\nnewline".to_vec()], 8);
    assert!(kept.is_empty());
    assert_eq!(extra, 1);
}

#[cfg(debug_assertions)]
#[test]
fn race_target_accepts_relative_paths_only() {
    let workdir = Path::new("/tmp/wf13");
    assert_eq!(
        race_target(workdir, "payload.txt"),
        Some(PathBuf::from("/tmp/wf13/payload.txt"))
    );
    assert_eq!(
        race_target(workdir, "sub/dir/file.txt"),
        Some(PathBuf::from("/tmp/wf13/sub/dir/file.txt"))
    );
    let long = "x".repeat(257);
    for hostile in [
        "",
        "/abs/path.txt",
        "../escape.txt",
        "sub/../../escape.txt",
        "has\nnewline.txt",
        long.as_str(),
    ] {
        assert_eq!(race_target(workdir, hostile), None, "{hostile:?}");
    }
}

#[test]
fn promotion_disables_hooks_with_the_host_null_device() {
    assert_eq!(disabled_hooks_config(true).unwrap(), "core.hooksPath=NUL");
    assert_eq!(
        disabled_hooks_config(false).unwrap(),
        "core.hooksPath=/dev/null"
    );
}

#[test]
fn hooks_config_value_passes_clean_paths_and_fails_closed() {
    let value = hooks_config_value(Path::new("/tmp/wefton-hooks-1")).unwrap();
    assert!(value.starts_with("core.hooksPath="));
    assert!(value.ends_with("wefton-hooks-1"));
    assert_eq!(hooks_config_value(Path::new("/tmp/has\nnewline")), None);
    #[cfg(unix)]
    {
        let hostile = Path::new(OsStr::from_bytes(b"/tmp/\xff"));
        assert_eq!(hooks_config_value(hostile), None);
    }
}

#[test]
#[cfg(windows)]
fn hooks_config_value_uses_forward_slashes_on_windows() {
    let value = hooks_config_value(Path::new(r"C:\Temp\wefton-hooks-1")).unwrap();
    assert_eq!(value, "core.hooksPath=C:/Temp/wefton-hooks-1");
}

#[test]
fn collision_matches_exact_and_nested_paths_only() {
    assert!(collides(
        &[b"promoted.txt".as_slice()],
        &[b"promoted.txt".as_slice()]
    ));
    assert!(!collides(
        &[b"unrelated.txt".as_slice()],
        &[b"promoted.txt".as_slice()]
    ));
    assert!(collides(&[b"a".as_slice()], &[b"a/b".as_slice()]));
    assert!(!collides(
        &[b"docs/notes.txt".as_slice()],
        &[b"docs/guide.txt".as_slice()]
    ));
    assert!(!collides(&[], &[b"promoted.txt".as_slice()]));
}

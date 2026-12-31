#[test]
fn d59_promote_checked_out_race_ignored_refused() {
    let f = Fixture::seeded(None);
    f.git(&["switch", "main"]);
    fs::write(f.repo.join(".gitignore"), "payload.txt\n").unwrap();
    let base = f.commit("ignore");
    fs::write(f.repo.join("payload.txt"), "from-tip").unwrap();
    f.git(&["add", "--force", "payload.txt"]);
    let tip = f.tip(&base, INTEGRATION, "approved");
    f.approve(TASK, Some(&tip));
    f.git(&["switch", "main"]);
    assert!(f.git(&["status", "--porcelain"]).is_empty());
    let out = f
        .promote(TASK, INTEGRATION, &base, HUMAN)
        .env("WEFTON_TEST_PROMOTE_RACE", "payload.txt")
        .output()
        .unwrap();
    expect(
        &out,
        false,
        "promote_worktree_collision",
        "would be overwritten",
        "會被快轉覆寫",
    );
    let message = transcript(&out);
    assert!(message.contains("payload.txt"), "{message}");
    f.main_is(&base);
    assert_eq!(f.git(&["rev-parse", "HEAD"]), base);
    assert_eq!(
        fs::read_to_string(f.repo.join("payload.txt")).unwrap(),
        "wefton-promote-race"
    );
    fs::remove_file(f.repo.join("payload.txt")).unwrap();
    let out = f.promote(TASK, INTEGRATION, &base, HUMAN).output().unwrap();
    expect(
        &out,
        true,
        "promote_succeeded",
        "Promoted main",
        "已推進主分支",
    );
    f.main_is(&tip);
    assert_eq!(
        fs::read_to_string(f.repo.join("payload.txt")).unwrap(),
        "from-tip"
    );
}

#[test]
fn d59_promote_checked_out_txn_commit_failure_restores() {
    let f = Fixture::seeded(None);
    f.git(&["switch", "main"]);
    fs::write(f.repo.join(".gitignore"), "ignored.txt\n").unwrap();
    let base = f.commit("ignore");
    fs::write(f.repo.join("promoted.txt"), "from-tip").unwrap();
    let tip = f.tip(&base, INTEGRATION, "approved");
    f.approve(TASK, Some(&tip));
    f.git(&["switch", "main"]);
    fs::write(f.repo.join("ignored.txt"), "user-ignored").unwrap();
    assert!(f.git(&["status", "--porcelain"]).is_empty());
    let out = f
        .promote(TASK, INTEGRATION, &base, HUMAN)
        .env("WEFTON_TEST_PROMOTE_KILL_TXN", "1")
        .output()
        .unwrap();
    expect(
        &out,
        false,
        "promote_worktree_failed",
        "worktree unchanged",
        "工作樹未變動",
    );
    let message = transcript(&out);
    assert!(message.contains(&base), "{message}");
    f.main_is(&base);
    assert_eq!(f.git(&["symbolic-ref", "HEAD"]), MAIN);
    assert_eq!(f.git(&["rev-parse", "HEAD"]), base);
    assert!(f.git(&["status", "--porcelain"]).is_empty());
    assert!(!f.repo.join("promoted.txt").exists());
    assert_eq!(
        fs::read_to_string(f.repo.join("ignored.txt")).unwrap(),
        "user-ignored"
    );
    assert_eq!(f.git(&["rev-parse", INTEGRATION]), tip);
    // The hard kill leaves Git no chance to release its prepared locks.
    for reference in [MAIN, INTEGRATION] {
        assert!(!f.repo.join(format!(".git/{reference}.lock")).exists(), "{reference}");
    }
    let out = f.promote(TASK, INTEGRATION, &base, HUMAN).output().unwrap();
    expect(
        &out,
        true,
        "promote_succeeded",
        "Promoted main",
        "已推進主分支",
    );
    f.main_is(&tip);
    assert_eq!(
        fs::read_to_string(f.repo.join("promoted.txt")).unwrap(),
        "from-tip"
    );
    assert_eq!(
        fs::read_to_string(f.repo.join("ignored.txt")).unwrap(),
        "user-ignored"
    );
    assert!(f.git(&["status", "--porcelain"]).is_empty());
}

#[test]
fn d59_promote_checked_out_txn_commit_failure_detached_recovery() {
    let f = Fixture::seeded(None);
    f.git(&["switch", "main"]);
    fs::write(f.repo.join("tracked.txt"), "v1\n").unwrap();
    let base = f.commit("file base");
    f.git(&["switch", "--detach", &base]);
    fs::write(f.repo.join("tracked.txt"), "v2\n").unwrap();
    f.git(&["add", "--all"]);
    f.git(&["commit", "--message", "approved"]);
    let tip = f.git(&["rev-parse", "HEAD"]);
    f.git(&["update-ref", INTEGRATION, &tip]);
    f.approve(TASK, Some(&tip));
    f.git(&["switch", "main"]);
    assert!(f.git(&["status", "--porcelain"]).is_empty());
    let out = f
        .promote(TASK, INTEGRATION, &base, HUMAN)
        .env("WEFTON_TEST_PROMOTE_KILL_TXN", "1")
        .env("WEFTON_TEST_PROMOTE_DIRTY_AFTER_MERGE", "tracked.txt")
        .output()
        .unwrap();
    expect(
        &out,
        false,
        "promote_worktree_failed",
        "HEAD is detached",
        "已分離",
    );
    let message = transcript(&out);
    assert!(
        message.contains("checkout --no-overwrite-ignore --detach") && message.contains(&base),
        "{message}"
    );
    assert!(
        message.contains("symbolic-ref HEAD refs/heads/main"),
        "{message}"
    );
    assert!(message.contains(&tip), "{message}");
    assert!(
        message.contains("changed paths") && message.contains("變更路徑"),
        "{message}"
    );
    assert!(message.contains("tracked.txt"), "{message}");
    f.main_is(&base);
    assert_eq!(f.git(&["rev-parse", "HEAD"]), tip);
    assert_eq!(f.git(&["rev-parse", "--abbrev-ref", "HEAD"]), "HEAD");
    assert!(
        f.git_may_fail(&["diff", "--cached", "--quiet", "HEAD", "--"])
            .status
            .success(),
        "index must match detached HEAD: {}",
        f.git(&["status", "--porcelain"])
    );
    assert_eq!(
        fs::read_to_string(f.repo.join("tracked.txt")).unwrap(),
        "wefton-promote-dirty-after-merge"
    );
    let status = f.git(&["status", "--porcelain"]);
    assert!(status.contains("tracked.txt"), "{status}");
    f.git(&["checkout", "--", "tracked.txt"]);
    f.git(&["checkout", "--detach", &base]);
    f.git(&["symbolic-ref", "HEAD", MAIN]);
    assert_eq!(f.git(&["rev-parse", "HEAD"]), base);
    assert!(f.git(&["status", "--porcelain"]).is_empty());
}

#[cfg(unix)]
#[test]
fn d59_promote_checked_out_rollback_failed_lists_state() {
    let f = Fixture::seeded(None);
    f.git(&["switch", "main"]);
    fs::create_dir_all(f.repo.join("sub")).unwrap();
    fs::write(f.repo.join("sub/inner.txt"), "base-inner").unwrap();
    let base = f.commit("files");
    f.git(&["switch", "--detach", &base]);
    fs::write(f.repo.join("side.txt"), "side").unwrap();
    let moved = f.commit("side");
    f.git(&["switch", "--detach", &base]);
    fs::write(f.repo.join("sub/inner.txt"), "tip-inner").unwrap();
    f.git(&["add", "--all"]);
    f.git(&["commit", "--message", "approved"]);
    let tip = f.git(&["rev-parse", "HEAD"]);
    f.git(&["update-ref", INTEGRATION, &tip]);
    f.approve(TASK, Some(&tip));
    f.git(&["switch", "main"]);
    assert!(f.git(&["status", "--porcelain"]).is_empty());
    fs::write(f.repo.join("unrelated.txt"), "unrelated").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(f.repo.join("sub"), fs::Permissions::from_mode(0o555)).unwrap();
    }
    #[cfg(windows)]
    let _held = {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1 | 2)
            .open(f.repo.join("sub/inner.txt"))
            .unwrap()
    };
    let out = f
        .promote(TASK, INTEGRATION, &base, HUMAN)
        .env("PATH", racing_git(&f, "symbolic-ref", &moved))
        .output()
        .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(f.repo.join("sub"), fs::Permissions::from_mode(0o755)).unwrap();
    }
    expect(
        &out,
        false,
        "promote_worktree_failed",
        "promotion NOT completed",
        "此次推進未完成",
    );
    let message = transcript(&out);
    assert!(message.contains(&moved), "{message}");
    assert!(message.contains("changed paths"), "{message}");
    assert!(message.contains("變更路徑"), "{message}");
    assert!(message.contains("unrelated.txt"), "{message}");
    f.main_is(&moved);
    assert_eq!(
        fs::read_to_string(f.repo.join("sub/inner.txt")).unwrap(),
        "base-inner"
    );
    assert_eq!(
        fs::read_to_string(f.repo.join("unrelated.txt")).unwrap(),
        "unrelated"
    );
}

#[test]
fn d59_promote_checked_out_recheck_error_lists_state() {
    let f = Fixture::seeded(None);
    let base = f.base.clone();
    fs::write(f.repo.join("payload.txt"), "from-tip").unwrap();
    let tip = f.tip(&base, INTEGRATION, "approved");
    f.approve(TASK, Some(&tip));
    f.git(&["switch", "main"]);
    assert!(f.git(&["status", "--porcelain"]).is_empty());
    fs::write(f.repo.join("unrelated.txt"), "unrelated").unwrap();
    let object = f.repo.join(".git/objects").join(&tip[..2]).join(&tip[2..]);
    assert!(object.is_file());
    let mut permissions = fs::metadata(&object).unwrap().permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        permissions.set_mode(0o644);
    }
    #[cfg(windows)]
    {
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
    }
    fs::set_permissions(&object, permissions).unwrap();
    let raced = format!(".git/objects/{}/{}", &tip[..2], &tip[2..]);
    let out = f
        .promote(TASK, INTEGRATION, &base, HUMAN)
        .env("WEFTON_TEST_PROMOTE_RACE", &raced)
        .output()
        .unwrap();
    expect(
        &out,
        false,
        "promote_worktree_failed",
        "worktree unchanged",
        "工作樹未變動",
    );
    let message = transcript(&out);
    assert!(message.contains(&base), "{message}");
    assert!(message.contains("changed paths"), "{message}");
    assert!(message.contains("變更路徑"), "{message}");
    assert!(message.contains("unrelated.txt"), "{message}");
    f.main_is(&base);
    assert_eq!(
        fs::read_to_string(f.repo.join("unrelated.txt")).unwrap(),
        "unrelated"
    );
}

#[test]
fn refused_unknown_project_leaves_no_project_folder() {
    let f = Fixture::seeded(None);
    let unknown = real_project_id();
    assert_ne!(unknown, f.project_id);
    let missing = f.data.join("projects").join(&unknown);
    assert!(!missing.exists());
    let base = f.base.clone();
    let out = f
        .command_for(
            "promote",
            &[
                "--task",
                TASK,
                "--integration-ref",
                INTEGRATION,
                "--expect-main",
                &base,
            ],
            HUMAN,
            &unknown,
        )
        .output()
        .unwrap();
    expect(
        &out,
        false,
        "review_repo_unavailable",
        "Cannot confirm the project repository",
        "無法確認專案儲存庫",
    );
    let out = f
        .command_for(
            "bisect",
            &[
                "--base",
                &base,
                "--members",
                &base,
                "--integration-ref",
                INTEGRATION,
            ],
            HUMAN,
            &unknown,
        )
        .output()
        .unwrap();
    expect(
        &out,
        false,
        "review_repo_unavailable",
        "Cannot confirm the project repository",
        "無法確認專案儲存庫",
    );
    assert!(
        !missing.exists(),
        "refused review commands left {}",
        missing.display()
    );
}

#[test]
fn seeded_fifty_operation_invariants() {
    // Default: 6 seeded steps covering all five operation kinds (seed 16
    // draws [2, 0, 3, 1, 4, 0]), with the race landing mid-run so both the
    // single- and competing-proposal states are checked. WEFTON_TEST_LONG=1
    // restores the full 50-step run (also selects exhaustive fault sweeps).
    let long = std::env::var_os("WEFTON_TEST_LONG").is_some();
    let (steps, seed, expected) = if long {
        (50, 20_261_211_u64, [8, 8, 12, 14, 8])
    } else {
        (6, 16_u64, [2, 1, 1, 1, 1])
    };
    let f = Fixture::seeded(None);
    let mut proposals = HistoryStream::proposals(&f.repo);
    let mut observer = HistoryStream::observer(&f.repo);
    let mut singles = HistoryStream::promotions(&f.data);
    let mut second = None;
    let mut state = seed;
    let mut seen = [0; 5];
    let mut main = f.base.clone();
    for i in 0..steps {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        let kind = usize::try_from((state >> 32) % 5).unwrap();
        seen[kind] += 1;
        let start = if kind == 3 { &f.base } else { &main };
        let tip = proposals.proposal(start, INTEGRATION, &format!("proposal {i}"));
        f.approve(TASK, Some(if kind == 2 { &main } else { &tip }));
        if kind == 4 {
            let other = proposals.proposal(&main, SECOND, &format!("competing proposal {i}"));
            f.approve(TASK_TWO, Some(&other));
            let winner = f.race(&main, &tip, &other);
            observer.check_tips(&f.repo, &winner, &tip, Some(&other), Some(&main));
            main = winner;
            second = Some(other);
        } else {
            let refs_before = (kind != 0)
                .then(|| observer.check_tips(&f.repo, &main, &tip, second.as_deref(), None));
            let expected = if kind == 1 {
                "0".repeat(40)
            } else {
                main.clone()
            };
            let mut command = f.promote(TASK, INTEGRATION, &expected, HUMAN);
            let (reason, en, zh) = [
                ("promote_succeeded", "Promoted main", "已推進主分支"),
                ("promote_main_moved", "Main changed", "主分支已變動"),
                (
                    "promote_review_mismatch",
                    "Review does not match",
                    "審查與整合提交不符",
                ),
                ("promote_not_fast_forward", "not a fast-forward", "無法快轉"),
            ][kind];
            // Exercise each OS exit path directly once: the first success
            // and the first failure run the installed binary. Repeated
            // single commands use the same dispatcher over stdio.
            let direct =
                (kind == 0 && seen[0] == 1) || (kind != 0 && seen[1] + seen[2] + seen[3] == 1);
            if direct {
                expect(&command.output().unwrap(), kind == 0, reason, en, zh);
            } else {
                let (success, text) = singles.dispatch(i, &command);
                expect_result(success, &text, kind == 0, reason, en, zh);
            }
            if let Some(before) = refs_before {
                assert_eq!(
                    before,
                    observer.check_tips(&f.repo, &main, &tip, second.as_deref(), None)
                );
            } else {
                observer.check_tips(&f.repo, &tip, &tip, second.as_deref(), Some(&main));
                main = tip;
            }
        }
    }
    singles.finish();
    proposals.finish();
    observer.finish();
    assert_eq!(seen, expected);
    assert!(
        seen.iter().all(|&n| n > 0),
        "every operation kind must occur at least once: {seen:?}"
    );
}

#[test]
fn d59_promote_checked_out_edit_after_merge_promoted_with_notice() {
    let f = Fixture::seeded(None);
    f.git(&["switch", "main"]);
    fs::write(f.repo.join("tracked.txt"), "v1\n").unwrap();
    fs::write(f.repo.join("payload.txt"), "base\n").unwrap();
    let base = f.commit("file base");
    // The tip changes payload.txt only; tracked.txt is untouched by it.
    f.git(&["switch", "--detach", &base]);
    fs::write(f.repo.join("payload.txt"), "from-tip\n").unwrap();
    f.git(&["add", "--all"]);
    f.git(&["commit", "--message", "approved"]);
    let tip = f.git(&["rev-parse", "HEAD"]);
    f.git(&["update-ref", INTEGRATION, &tip]);
    f.approve(TASK, Some(&tip));
    f.git(&["switch", "main"]);
    assert!(f.git(&["status", "--porcelain"]).is_empty());
    // The person edits the untouched tracked file while the promote runs,
    // landing after the merge: main moves, and the edit is left alone.
    let out = f
        .promote(TASK, INTEGRATION, &base, HUMAN)
        .env("WEFTON_TEST_PROMOTE_DIRTY_AFTER_MERGE", "tracked.txt")
        .output()
        .unwrap();
    expect(
        &out,
        true,
        "promote_succeeded",
        "Promoted main",
        "已推進主分支",
    );
    let message = transcript(&out);
    assert!(
        message.contains("tracked.txt"),
        "the success notice must name what was left alone: {message}"
    );
    f.main_is(&tip);
    // The record says the same thing: promoted.
    let batch = f
        .project
        .get("integration-batches", "first")
        .unwrap()
        .unwrap();
    assert_eq!(
        batch.fields.get("state"),
        Some(&JsonValue::String("promoted".into())),
        "record and answer must agree on promoted"
    );
    // The person's edit is preserved, and the worktree still sits on main.
    assert_eq!(
        fs::read_to_string(f.repo.join("tracked.txt")).unwrap(),
        "wefton-promote-dirty-after-merge"
    );
    assert_eq!(
        fs::read_to_string(f.repo.join("payload.txt")).unwrap(),
        "from-tip\n"
    );
    assert_eq!(f.git(&["symbolic-ref", "HEAD"]), MAIN);
    let status = f.git(&["status", "--porcelain"]);
    assert!(status.contains("tracked.txt"), "{status}");
}

#[test]
fn d59_promote_checked_out_edit_during_merge_not_promoted() {
    let f = Fixture::seeded(None);
    let base = f.base.clone();
    fs::write(f.repo.join("payload.txt"), "from-tip").unwrap();
    let tip = f.tip(&base, INTEGRATION, "approved");
    f.approve(TASK, Some(&tip));
    f.git(&["switch", "main"]);
    assert!(f.git(&["status", "--porcelain"]).is_empty());
    // The person edits a file the promotion touches while it runs: the merge
    // cannot land, main does not move, and nothing is recorded as promoted.
    let out = f
        .promote(TASK, INTEGRATION, &base, HUMAN)
        .env("WEFTON_TEST_PROMOTE_RACE", "payload.txt")
        .output()
        .unwrap();
    expect(
        &out,
        false,
        "promote_worktree_collision",
        "would be overwritten",
        "會被快轉覆寫",
    );
    f.main_is(&base);
    let batch = f
        .project
        .get("integration-batches", "first")
        .unwrap()
        .unwrap();
    assert_ne!(
        batch.fields.get("state"),
        Some(&JsonValue::String("promoted".into())),
        "a promote that did not move main must record nothing as promoted"
    );
    assert_eq!(
        fs::read_to_string(f.repo.join("payload.txt")).unwrap(),
        "wefton-promote-race"
    );
    let _ = tip;
}

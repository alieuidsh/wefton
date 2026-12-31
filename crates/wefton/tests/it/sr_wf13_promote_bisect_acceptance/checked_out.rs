#[test]
fn lnx_d59_promote_ff_checked_out_main() {
    let f = Fixture::seeded(None);
    let base = f.base.clone();
    fs::write(f.repo.join("promoted.txt"), "promoted").unwrap();
    let tip = f.tip(&base, INTEGRATION, "approved");
    f.approve(TASK, Some(&tip));
    f.git(&["switch", "main"]);
    assert!(f.git(&["status", "--porcelain"]).is_empty());
    let out = f.promote(TASK, INTEGRATION, &base, HUMAN).output().unwrap();
    expect(
        &out,
        true,
        "promote_succeeded",
        "Promoted main",
        "已推進主分支",
    );
    assert!(transcript(&out).contains(&base) && transcript(&out).contains(&tip));
    f.main_is(&tip);
    assert_eq!(
        f.git(&["reflog", "show", "--format=%H", MAIN]),
        format!("{tip}\n{base}")
    );
    assert_eq!(
        fs::read_to_string(f.repo.join("promoted.txt")).unwrap(),
        "promoted"
    );
    assert!(f.git(&["status", "--porcelain"]).is_empty());
    assert_eq!(f.git(&["rev-parse", INTEGRATION]), tip);
    #[cfg(target_os = "linux")]
    {
        let current = f.data.join("index").join(&f.project_id).join("CURRENT");
        let ptr: Value = serde_json::from_str(&fs::read_to_string(&current).unwrap()).unwrap();
        assert_eq!(ptr.get("commit").and_then(Value::as_str), Some(tip.as_str()), "review promote must refresh the base code index CURRENT pointer");
    }
}

#[test]
fn d59_promote_checked_out_linked_worktree() {
    let f = Fixture::seeded(None);
    let base = f.base.clone();
    fs::write(f.repo.join("linked.txt"), "linked").unwrap();
    let tip = f.tip(&base, INTEGRATION, "approved");
    f.approve(TASK, Some(&tip));
    let link = f.repo.parent().unwrap().join("link");
    f.git(&["worktree", "add", link.to_str().unwrap(), "main"]);
    assert!(f.git_in(&link, &["status", "--porcelain"]).is_empty());
    let out = f.promote(TASK, INTEGRATION, &base, HUMAN).output().unwrap();
    expect(
        &out,
        true,
        "promote_succeeded",
        "Promoted main",
        "已推進主分支",
    );
    f.main_is(&tip);
    assert_eq!(f.git_in(&link, &["rev-parse", "HEAD"]), tip);
    assert_eq!(
        fs::read_to_string(link.join("linked.txt")).unwrap(),
        "linked"
    );
    assert!(f.git_in(&link, &["status", "--porcelain"]).is_empty());
}

#[test]
fn d59_promote_checked_out_dirty_refused() {
    let f = Fixture::seeded(None);
    f.git(&["switch", "main"]);
    fs::write(f.repo.join("tracked.txt"), "v1").unwrap();
    let base = f.commit("tracked");
    fs::write(f.repo.join("draft.txt"), "from-tip").unwrap();
    let tip = f.tip(&base, INTEGRATION, "approved");
    f.approve(TASK, Some(&tip));
    f.git(&["switch", "main"]);
    assert!(f.git(&["status", "--porcelain"]).is_empty());
    fs::write(f.repo.join("draft.txt"), "draft").unwrap();
    let out = f.promote(TASK, INTEGRATION, &base, HUMAN).output().unwrap();
    expect(&out, false, "promote_worktree_dirty", "in the way", "擋住");
    f.main_is(&base);
    assert_eq!(
        fs::read_to_string(f.repo.join("draft.txt")).unwrap(),
        "draft"
    );
    fs::remove_file(f.repo.join("draft.txt")).unwrap();
    fs::write(f.repo.join("tracked.txt"), "v2").unwrap();
    let out = f.promote(TASK, INTEGRATION, &base, HUMAN).output().unwrap();
    expect(
        &out,
        false,
        "promote_worktree_dirty",
        "not clean",
        "不是乾淨",
    );
    f.main_is(&base);
    assert_eq!(
        fs::read_to_string(f.repo.join("tracked.txt")).unwrap(),
        "v2"
    );
    f.git(&["checkout", "--", "tracked.txt"]);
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
        fs::read_to_string(f.repo.join("draft.txt")).unwrap(),
        "from-tip"
    );
}

#[test]
fn d59_promote_checked_out_crash_recovery() {
    let f = Fixture::seeded(None);
    let base = f.base.clone();
    fs::write(f.repo.join("payload.txt"), "payload").unwrap();
    let tip = f.tip(&base, INTEGRATION, "approved");
    f.approve(TASK, Some(&tip));
    f.git(&["switch", "main"]);
    f.git(&["read-tree", "-u", "--reset", &tip]);
    assert!(!f.git(&["status", "--porcelain"]).is_empty());
    let out = f.promote(TASK, INTEGRATION, &base, HUMAN).output().unwrap();
    expect(
        &out,
        false,
        "promote_worktree_diverged",
        "disagree",
        "不一致",
    );
    let message = transcript(&out);
    assert!(
        message.contains("merge --ff-only") && message.contains(&tip),
        "{message}"
    );
    f.main_is(&base);
    f.git(&["merge", "--ff-only", &tip]);
    f.main_is(&tip);
    assert!(f.git(&["status", "--porcelain"]).is_empty());
    f.git(&["reset", "--hard", &base]);
    f.git(&["update-ref", MAIN, &tip]);
    assert!(!f.git(&["status", "--porcelain"]).is_empty());
    let out = f.promote(TASK, INTEGRATION, &base, HUMAN).output().unwrap();
    expect(
        &out,
        false,
        "promote_worktree_diverged",
        "disagree",
        "不一致",
    );
    let message = transcript(&out);
    assert!(
        message.contains("reset --hard") && message.contains("refs/heads/main"),
        "{message}"
    );
    f.main_is(&tip);
    f.git(&["reset", "--hard", MAIN]);
    assert!(f.git(&["status", "--porcelain"]).is_empty());
}

#[test]
fn d59_promote_checked_out_lock_reports_precisely() {
    let f = Fixture::seeded(None);
    let base = f.base.clone();
    let tip = f.tip(&base, INTEGRATION, "approved");
    f.approve(TASK, Some(&tip));
    f.git(&["switch", "main"]);
    let lock = f.repo.join(".git/refs/heads/main.lock");
    fs::write(&lock, "").unwrap();
    let out = f.promote(TASK, INTEGRATION, &base, HUMAN).output().unwrap();
    expect(
        &out,
        false,
        "promote_main_moved",
        "could not be locked",
        "無法鎖定",
    );
    f.main_is(&base);
    assert!(f.git(&["status", "--porcelain"]).is_empty());
    assert!(lock.is_file());
    fs::remove_file(lock).unwrap();
    f.git(&["fsck", "--full"]);
    let out = f.promote(TASK, INTEGRATION, &base, HUMAN).output().unwrap();
    expect(
        &out,
        true,
        "promote_succeeded",
        "Promoted main",
        "已推進主分支",
    );
    f.main_is(&tip);
}

#[test]
fn d59_promote_checked_out_hook_suppressed() {
    let f = Fixture::seeded(None);
    let base = f.base.clone();
    fs::write(f.repo.join("promoted.txt"), "promoted").unwrap();
    let tip = f.tip(&base, INTEGRATION, "approved");
    f.approve(TASK, Some(&tip));
    f.git(&["switch", "main"]);
    assert!(f.git(&["status", "--porcelain"]).is_empty());
    let hooks = f.repo.join(".git/hooks");
    fs::create_dir_all(&hooks).unwrap();
    for (name, marker) in [
        ("post-merge", "post-merge.ran"),
        ("post-checkout", "post-checkout.ran"),
    ] {
        let hook = hooks.join(name);
        fs::write(
            &hook,
            format!("#!/bin/sh\necho ran >> \"{marker}\"\nexit 1\n"),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        }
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
    assert!(
        !f.repo.join("post-merge.ran").exists(),
        "post-merge hook ran"
    );
    assert!(
        !f.repo.join("post-checkout.ran").exists(),
        "post-checkout hook ran"
    );
    assert!(f.git(&["status", "--porcelain"]).is_empty());
}

fn rebase_stopped(f: &Fixture) {
    let rebase = f.git_may_fail(&["rebase", MAIN]);
    assert!(
        !rebase.status.success(),
        "conflicting rebase should stop: {}",
        transcript(&rebase)
    );
    assert!(
        f.repo.join(".git/rebase-merge").exists() || f.repo.join(".git/rebase-apply").exists(),
        "no rebase state directory: {}",
        transcript(&rebase)
    );
}

#[test]
fn d59_promote_checked_out_rebase_busy_refused() {
    let f = Fixture::seeded(None);
    fs::write(f.repo.join("tracked.txt"), "common\n").unwrap();
    let base = f.commit("file base");
    f.git(&["update-ref", MAIN, &base]);
    f.git(&["switch", "--detach", &base]);
    fs::write(f.repo.join("tracked.txt"), "main-side\n").unwrap();
    let moved = f.commit("main advance");
    f.git(&["update-ref", MAIN, &moved]);
    let tip = f.tip(&moved, INTEGRATION, "approved");
    f.approve(TASK, Some(&tip));
    f.git(&["switch", "-c", "side", &base]);
    fs::write(f.repo.join("tracked.txt"), "side\n").unwrap();
    f.commit("side work");
    rebase_stopped(&f);
    let out = f
        .promote(TASK, INTEGRATION, &moved, HUMAN)
        .output()
        .unwrap();
    expect(&out, false, "promote_worktree_busy", "rebase", "變基");
    let message = transcript(&out);
    assert!(
        // Git prints its paths with forward slashes on every platform.
        message
            .replace('\\', "/")
            .contains(&f.repo.to_str().unwrap().replace('\\', "/")),
        "busy refusal must name the worktree: {message}"
    );
    assert_eq!(f.git(&["rev-parse", MAIN]), moved);
    f.git(&["rebase", "--abort"]);
    assert!(f.git(&["status", "--porcelain"]).is_empty());
    let out = f
        .promote(TASK, INTEGRATION, &moved, HUMAN)
        .output()
        .unwrap();
    expect(
        &out,
        true,
        "promote_succeeded",
        "Promoted main",
        "已推進主分支",
    );
    f.main_is(&tip);
}

#[test]
fn d59_promote_linked_worktree_busy_refused() {
    let f = Fixture::seeded(None);
    fs::write(f.repo.join("tracked.txt"), "common\n").unwrap();
    let base = f.commit("file base");
    f.git(&["update-ref", MAIN, &base]);
    f.git(&["switch", "--detach", &base]);
    fs::write(f.repo.join("tracked.txt"), "main-side\n").unwrap();
    let moved = f.commit("main advance");
    f.git(&["update-ref", MAIN, &moved]);
    let tip = f.tip(&moved, INTEGRATION, "approved");
    f.approve(TASK, Some(&tip));
    let link = f.repo.parent().unwrap().join("link");
    f.git(&["worktree", "add", link.to_str().unwrap(), "main"]);
    assert!(f.git_in(&link, &["status", "--porcelain"]).is_empty());
    f.git(&["switch", "-c", "side", &base]);
    fs::write(f.repo.join("tracked.txt"), "side\n").unwrap();
    f.commit("side work");
    rebase_stopped(&f);
    let out = f
        .promote(TASK, INTEGRATION, &moved, HUMAN)
        .output()
        .unwrap();
    expect(&out, false, "promote_worktree_busy", "rebase", "變基");
    let message = transcript(&out);
    assert!(
        // Git prints its paths with forward slashes on every platform.
        message
            .replace('\\', "/")
            .contains(&f.repo.to_str().unwrap().replace('\\', "/")),
        "busy refusal must name the worktree: {message}"
    );
    assert_eq!(f.git(&["rev-parse", MAIN]), moved);
    f.git(&["rebase", "--abort"]);
    assert!(f.git_in(&link, &["status", "--porcelain"]).is_empty());
    let out = f
        .promote(TASK, INTEGRATION, &moved, HUMAN)
        .output()
        .unwrap();
    expect(
        &out,
        true,
        "promote_succeeded",
        "Promoted main",
        "已推進主分支",
    );
    f.main_is(&tip);
    assert_eq!(f.git_in(&link, &["rev-parse", "HEAD"]), tip);
}

#[test]
fn d59_promote_checked_out_untracked_permitted_and_collision_refused() {
    let f = Fixture::seeded(None);
    let base = f.base.clone();
    fs::write(f.repo.join("promoted.txt"), "promoted").unwrap();
    let first = f.tip(&base, INTEGRATION, "approved");
    f.approve(TASK, Some(&first));
    f.git(&["switch", "main"]);
    assert!(f.git(&["status", "--porcelain"]).is_empty());
    fs::write(f.repo.join("unrelated.txt"), "unrelated").unwrap();
    let out = f.promote(TASK, INTEGRATION, &base, HUMAN).output().unwrap();
    expect(
        &out,
        true,
        "promote_succeeded",
        "Promoted main",
        "已推進主分支",
    );
    f.main_is(&first);
    assert_eq!(
        fs::read_to_string(f.repo.join("promoted.txt")).unwrap(),
        "promoted"
    );
    assert_eq!(
        fs::read_to_string(f.repo.join("unrelated.txt")).unwrap(),
        "unrelated"
    );
    fs::write(f.repo.join("blocked.txt"), "from-tip").unwrap();
    let second = f.tip(&first, INTEGRATION, "approved two");
    f.approve(TASK, Some(&second));
    f.git(&["switch", "main"]);
    assert!(f.git(&["status", "--porcelain"]).is_empty());
    fs::write(f.repo.join("blocked.txt"), "collision").unwrap();
    let out = f
        .promote(TASK, INTEGRATION, &first, HUMAN)
        .output()
        .unwrap();
    expect(&out, false, "promote_worktree_dirty", "in the way", "擋住");
    f.main_is(&first);
    assert_eq!(
        fs::read_to_string(f.repo.join("blocked.txt")).unwrap(),
        "collision"
    );
    fs::remove_file(f.repo.join("blocked.txt")).unwrap();
    let out = f
        .promote(TASK, INTEGRATION, &first, HUMAN)
        .output()
        .unwrap();
    expect(
        &out,
        true,
        "promote_succeeded",
        "Promoted main",
        "已推進主分支",
    );
    f.main_is(&second);
    assert_eq!(
        fs::read_to_string(f.repo.join("blocked.txt")).unwrap(),
        "from-tip"
    );
    assert_eq!(
        fs::read_to_string(f.repo.join("unrelated.txt")).unwrap(),
        "unrelated"
    );
}

#[test]
fn d59_promote_linked_worktree_untracked_permitted_and_collision_refused() {
    let f = Fixture::seeded(None);
    let base = f.base.clone();
    fs::write(f.repo.join("linked.txt"), "linked").unwrap();
    let first = f.tip(&base, INTEGRATION, "approved");
    f.approve(TASK, Some(&first));
    let link = f.repo.parent().unwrap().join("link");
    f.git(&["worktree", "add", link.to_str().unwrap(), "main"]);
    assert!(f.git_in(&link, &["status", "--porcelain"]).is_empty());
    fs::write(link.join("unrelated.txt"), "unrelated").unwrap();
    let out = f.promote(TASK, INTEGRATION, &base, HUMAN).output().unwrap();
    expect(
        &out,
        true,
        "promote_succeeded",
        "Promoted main",
        "已推進主分支",
    );
    f.main_is(&first);
    assert_eq!(
        fs::read_to_string(link.join("linked.txt")).unwrap(),
        "linked"
    );
    assert_eq!(
        fs::read_to_string(link.join("unrelated.txt")).unwrap(),
        "unrelated"
    );
    fs::write(f.repo.join("blocked.txt"), "from-tip").unwrap();
    let second = f.tip(&first, INTEGRATION, "approved two");
    f.approve(TASK, Some(&second));
    fs::write(link.join("blocked.txt"), "collision").unwrap();
    let out = f
        .promote(TASK, INTEGRATION, &first, HUMAN)
        .output()
        .unwrap();
    expect(&out, false, "promote_worktree_dirty", "in the way", "擋住");
    f.main_is(&first);
    assert_eq!(
        fs::read_to_string(link.join("blocked.txt")).unwrap(),
        "collision"
    );
    fs::remove_file(link.join("blocked.txt")).unwrap();
    let out = f
        .promote(TASK, INTEGRATION, &first, HUMAN)
        .output()
        .unwrap();
    expect(
        &out,
        true,
        "promote_succeeded",
        "Promoted main",
        "已推進主分支",
    );
    f.main_is(&second);
    assert_eq!(f.git_in(&link, &["rev-parse", "HEAD"]), second);
    assert_eq!(
        fs::read_to_string(link.join("blocked.txt")).unwrap(),
        "from-tip"
    );
    assert_eq!(
        fs::read_to_string(link.join("unrelated.txt")).unwrap(),
        "unrelated"
    );
}

#[test]
fn d59_promote_checked_out_ignored_collision_refused() {
    let f = Fixture::seeded(None);
    f.git(&["switch", "main"]);
    fs::write(f.repo.join(".gitignore"), "payload.txt\n").unwrap();
    let base = f.commit("ignore");
    fs::write(f.repo.join("payload.txt"), "from-tip").unwrap();
    f.git(&["add", "--force", "payload.txt"]);
    let tip = f.tip(&base, INTEGRATION, "approved");
    f.approve(TASK, Some(&tip));
    f.git(&["switch", "main"]);
    fs::write(f.repo.join("payload.txt"), "user").unwrap();
    assert!(
        f.git(&["status", "--porcelain=v1", "--ignored=matching"])
            .contains("payload.txt")
    );
    let out = f.promote(TASK, INTEGRATION, &base, HUMAN).output().unwrap();
    expect(&out, false, "promote_worktree_dirty", "in the way", "擋住");
    f.main_is(&base);
    assert_eq!(
        fs::read_to_string(f.repo.join("payload.txt")).unwrap(),
        "user"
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
fn d59_promote_checked_out_race_collision_refused() {
    let f = Fixture::seeded(None);
    let base = f.base.clone();
    fs::write(f.repo.join("payload.txt"), "from-tip").unwrap();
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
    f.main_is(&base);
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
}

#[test]
fn d59_promote_checked_out_failure_reports_real_state() {
    let f = Fixture::seeded(None);
    let base = f.base.clone();
    fs::write(f.repo.join("payload.txt"), "from-tip").unwrap();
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
    assert!(message.contains(&base), "{message}");
    assert!(message.contains("payload.txt"), "{message}");
    f.main_is(&base);
}

#[test]
fn d59_promote_checked_out_concurrent_one_wins() {
    let mut seed = seed::Seed::new();
    for _ in 0..5 {
        let f = seed.fixture();
        let base = f.base.clone();
        f.git(&["switch", "main"]);
        let one = f.tip(&base, INTEGRATION, "first");
        let two = f.tip(&one, SECOND, "second");
        f.approve(TASK, Some(&one));
        f.approve(TASK_TWO, Some(&two));
        f.git(&["switch", "main"]);
        assert!(f.git(&["status", "--porcelain"]).is_empty());
        let launch = |task, branch| {
            f.promote(task, branch, &base, "human:operator")
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        };
        let a = launch(TASK, INTEGRATION);
        let b = launch(TASK_TWO, SECOND);
        let a = a.wait_with_output().unwrap();
        let b = b.wait_with_output().unwrap();
        assert_ne!(
            a.status.success(),
            b.status.success(),
            "{}\n{}",
            transcript(&a),
            transcript(&b)
        );
        let (win, lose, oid) = if a.status.success() {
            (a, b, one)
        } else {
            (b, a, two)
        };
        expect(
            &win,
            true,
            "promote_succeeded",
            "Promoted main",
            "已推進主分支",
        );
        let message = transcript(&lose);
        assert!(!lose.status.success(), "{message}");
        assert!(
            message.contains("promote_main_moved") || message.contains("promote_worktree_busy"),
            "loser must fail closed: {message}"
        );
        assert!(
            (message.contains("Main changed") && message.contains("主分支已變動"))
                || (message.contains("in progress") && message.contains("工作樹")),
            "loser must stay bilingual: {message}"
        );
        f.main_is(&oid);
        f.git(&["merge-base", "--is-ancestor", &base, &oid]);
        assert!(f.git(&["status", "--porcelain"]).is_empty());
    }
    seed.check(5);
}

#[cfg(unix)]
#[test]
fn d59_promote_checked_out_expect_main_race_refused() {
    let f = Fixture::seeded(None);
    let base = f.base.clone();
    f.git(&["switch", "main"]);
    let one = f.tip(&base, SECOND, "first");
    let two = f.tip(&one, INTEGRATION, "approved");
    f.approve(TASK, Some(&two));
    f.git(&["switch", "main"]);
    assert!(f.git(&["status", "--porcelain"]).is_empty());
    let out = f
        .promote(TASK, INTEGRATION, &base, HUMAN)
        .env("PATH", racing_git(&f, "--detach", &one))
        .output()
        .unwrap();
    expect(
        &out,
        false,
        "promote_main_moved",
        "Main changed",
        "主分支已變動",
    );
    f.main_is(&one);
    assert_eq!(f.git(&["rev-parse", "HEAD"]), one);
    assert_eq!(f.git(&["symbolic-ref", "HEAD"]), MAIN);
    assert!(f.git(&["status", "--porcelain"]).is_empty());
    assert_eq!(f.git(&["rev-parse", INTEGRATION]), two);
    assert_eq!(f.git(&["rev-parse", SECOND]), one);
}

#[test]
fn d59_promote_linked_worktree_mid_rebase_of_main_held() {
    let f = Fixture::seeded(None);
    fs::write(f.repo.join("tracked.txt"), "common\n").unwrap();
    let base = f.commit("file base");
    f.git(&["update-ref", MAIN, &base]);
    f.git(&["switch", "--detach", &base]);
    fs::write(f.repo.join("tracked.txt"), "main-side\n").unwrap();
    let moved = f.commit("main advance");
    f.git(&["update-ref", MAIN, &moved]);
    let tip = f.tip(&moved, INTEGRATION, "approved");
    f.approve(TASK, Some(&tip));
    // A side branch conflicting with main's advance.
    f.git(&["switch", "-c", "side", &base]);
    fs::write(f.repo.join("tracked.txt"), "side\n").unwrap();
    f.commit("side work");
    f.git(&["switch", "--detach", &moved]);
    // The person's linked worktree on main, mid-rebase: HEAD detached.
    let link = f.repo.parent().unwrap().join("link");
    f.git(&["worktree", "add", link.to_str().unwrap(), "main"]);
    let rebase = git_in_may_fail(&link, &["rebase", "side"]);
    assert!(
        !rebase.status.success(),
        "conflicting rebase should stop: {}",
        transcript(&rebase)
    );
    // Preconditions of the blind spot: detached HEAD, no `branch` line for
    // the link, and the rebase state names main.
    assert!(
        !git_in_may_fail(&link, &["symbolic-ref", "-q", "HEAD"])
            .status
            .success(),
        "link HEAD must be detached mid-rebase"
    );
    let listed = f.git(&["worktree", "list", "--porcelain"]);
    let link_line = format!("worktree {}", link.to_str().unwrap().replace('\\', "/"));
    let mut in_link = false;
    let mut link_has_branch = false;
    for line in listed.lines() {
        if line.replace('\\', "/") == link_line {
            in_link = true;
            continue;
        }
        if line.starts_with("worktree ") {
            in_link = false;
        }
        if in_link && line.starts_with("branch ") {
            link_has_branch = true;
        }
    }
    assert!(
        !link_has_branch,
        "precondition: detached link has no branch line:\n{listed}"
    );
    let admin = f.git_in(&link, &["rev-parse", "--absolute-git-dir"]);
    let head_name = ["rebase-merge/head-name", "rebase-apply/head-name"]
        .into_iter()
        .filter_map(|name| fs::read_to_string(Path::new(&admin).join(name)).ok())
        .next()
        .unwrap_or_default();
    assert_eq!(
        head_name.trim(),
        MAIN,
        "precondition: the stopped rebase is a rebase of main"
    );
    // The promote is held: main is checked out there, mid-rebase.
    let out = f
        .promote(TASK, INTEGRATION, &moved, HUMAN)
        .output()
        .unwrap();
    expect(&out, false, "promote_worktree_busy", "rebase", "變基");
    let message = transcript(&out);
    assert!(
        message
            .replace('\\', "/")
            .contains(&link.to_str().unwrap().replace('\\', "/")),
        "busy refusal must name the linked worktree: {message}"
    );
    assert_eq!(f.git(&["rev-parse", MAIN]), moved);
    f.git_in(&link, &["rebase", "--abort"]);
    assert!(f.git_in(&link, &["status", "--porcelain"]).is_empty());
    let out = f
        .promote(TASK, INTEGRATION, &moved, HUMAN)
        .output()
        .unwrap();
    expect(
        &out,
        true,
        "promote_succeeded",
        "Promoted main",
        "已推進主分支",
    );
    f.main_is(&tip);
    assert_eq!(f.git_in(&link, &["rev-parse", "HEAD"]), tip);
}

#[cfg(unix)]
fn racing_git(f: &Fixture, operation: &str, moved: &str) -> String {
    let dir = f.data.join("race");
    fs::create_dir_all(&dir).unwrap();
    let shim = format!(
        r#"#!/bin/sh
if printf '%s\n' "$@" | grep -qx -- '{operation}' && {{ [ '{operation}' != symbolic-ref ] || [ "$(printf '%s\n' "$@" | tail -3 | paste -sd" ")" = "symbolic-ref HEAD refs/heads/main" ]; }}; then
    /usr/bin/git update-ref refs/heads/main {moved} || exit 2
fi
exec /usr/bin/git "$@"
"#
    );
    wefton_testkit::exec_fixture::write_executable(&dir.join("git"), shim.as_bytes(), 0o755)
        .unwrap();
    format!("{}:/usr/bin:/bin", dir.display())
}

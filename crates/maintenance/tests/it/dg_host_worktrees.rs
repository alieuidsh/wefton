#[allow(dead_code)]
#[path = "dg_host/harness.rs"]
mod harness;
use harness::*;

#[test]
fn dg_host_a1_retired_clean_pushed_removed_branch_kept() {
    let fixture = setup("a1");
    let path = add_tree(
        &fixture,
        "a1",
        "RETIRED",
        "wt",
        "wt-a1",
        TreeMode::CleanPushed,
        Some(20),
    );
    let worktrees = run_worktrees(&fixture, false);
    assert!(worktrees.removed.contains(&path), "removed: {worktrees:?}");
    assert!(worktrees.kept.is_empty(), "nothing kept: {worktrees:?}");
    assert!(
        std::fs::symlink_metadata(&path).is_err(),
        "worktree is gone"
    );
    assert!(branch_exists(&fixture.repo, "wt-a1"), "branch is kept");
}

#[test]
fn dg_host_legacy_retired_clean_pushed_removed() {
    let fixture = setup("legacy1");
    let path = add_legacy_tree(
        &fixture,
        "legacy1",
        "RETIRED",
        "wt-legacy",
        "wt-legacy1",
        TreeMode::CleanPushed,
        Some(20),
    );
    let worktrees = run_worktrees(&fixture, false);
    assert!(worktrees.removed.contains(&path), "removed: {worktrees:?}");
    assert!(
        std::fs::symlink_metadata(&path).is_err(),
        "legacy worktree is gone"
    );
    assert!(branch_exists(&fixture.repo, "wt-legacy1"), "branch is kept");
}

#[test]
fn dg_host_legacy_dirty_kept_uncommitted_changes() {
    let fixture = setup("legacy2");
    let path = add_legacy_tree(
        &fixture,
        "legacy2",
        "RETIRED",
        "wt-legacy",
        "wt-legacy2",
        TreeMode::Dirty,
        Some(20),
    );
    let worktrees = run_worktrees(&fixture, false);
    assert_eq!(
        kept_reason(&worktrees, &path),
        WorktreeKeptReason::UncommittedChanges,
        "dirty legacy tree is kept by the same rule as new trees"
    );
    assert!(worktrees.removed.is_empty(), "nothing removed");
    assert!(path.is_dir(), "legacy worktree is intact");
}

#[test]
fn dg_host_a2_retired_recently_kept_within_retention() {
    let fixture = setup("a2");
    let path = add_tree(
        &fixture,
        "a2",
        "RETIRED",
        "wt",
        "wt-a2",
        TreeMode::CleanPushed,
        Some(5),
    );
    let worktrees = run_worktrees(&fixture, false);
    assert!(
        worktrees.removed.is_empty(),
        "nothing removed: {worktrees:?}"
    );
    assert_eq!(
        kept_reason(&worktrees, &path),
        WorktreeKeptReason::WithinRetentionPeriod,
        "recent retiree is kept"
    );
    assert!(path.is_dir(), "worktree is intact");
}

#[test]
fn dg_host_a3_dirty_kept_uncommitted_changes() {
    let fixture = setup("a3d");
    let path = add_tree(
        &fixture,
        "a3d",
        "RETIRED",
        "wt",
        "wt-a3d",
        TreeMode::Dirty,
        Some(20),
    );
    let worktrees = run_worktrees(&fixture, false);
    assert_eq!(
        kept_reason(&worktrees, &path),
        WorktreeKeptReason::UncommittedChanges,
        "dirty tree is kept"
    );
    assert!(
        worktrees.removed.is_empty(),
        "nothing removed: {worktrees:?}"
    );
    assert!(path.is_dir(), "worktree is intact");
}

#[test]
fn dg_host_a3_unmerged_kept_unpushed_commits() {
    let fixture = setup("a3u");
    let path = add_tree(
        &fixture,
        "a3u",
        "RETIRED",
        "wt",
        "wt-a3u",
        TreeMode::Unmerged,
        Some(20),
    );
    let worktrees = run_worktrees(&fixture, false);
    assert_eq!(
        kept_reason(&worktrees, &path),
        WorktreeKeptReason::UnmergedOrUnpushedCommits,
        "unpushed tree is kept"
    );
    assert!(
        worktrees.removed.is_empty(),
        "nothing removed: {worktrees:?}"
    );
    assert!(path.is_dir(), "worktree is intact");
}

#[test]
fn dg_host_a4_open_task_kept_terminal_task_removed() {
    let fixture = setup("a4");
    let open = add_tree(
        &fixture,
        "a4o",
        "RETIRED",
        "wt-open",
        "wt-a4o",
        TreeMode::CleanPushed,
        Some(20),
    );
    let done = add_tree(
        &fixture,
        "a4d",
        "RETIRED",
        "wt-done",
        "wt-a4d",
        TreeMode::CleanPushed,
        Some(20),
    );
    fixture.rig.task_row("t-open", "a4o", "ASSIGNED");
    fixture.rig.task_row("t-done", "a4d", "DONE");
    let worktrees = run_worktrees(&fixture, false);
    assert_eq!(
        kept_reason(&worktrees, &open),
        WorktreeKeptReason::OpenTask,
        "agent with an open task is kept"
    );
    assert!(open.is_dir(), "open-task worktree is intact");
    assert!(
        worktrees.removed.contains(&done),
        "terminal task does not block: {worktrees:?}"
    );
    assert!(
        std::fs::symlink_metadata(&done).is_err(),
        "done-task worktree is gone"
    );
}

#[test]
#[cfg(unix)]
fn dg_host_a5_symlink_to_repo_kept_repo_intact() {
    let fixture = setup("a5");
    let link = fixture.data.join("worktrees").join("p").join("alias");
    std::os::unix::fs::symlink(&fixture.repo, &link).unwrap();
    fixture
        .rig
        .agent_row("a5", "RETIRED", Some(&link), Some(20), fixture.now);
    let worktrees = run_worktrees(&fixture, false);
    assert!(
        worktrees.removed.is_empty(),
        "nothing removed: {worktrees:?}"
    );
    assert!(
        worktrees.kept.iter().any(|kept| kept.path == link),
        "alias is listed kept: {worktrees:?}"
    );
    assert!(
        fixture.repo.join("seed.txt").is_file(),
        "project repo is intact"
    );
    assert!(link.exists(), "alias itself is untouched");
}

#[test]
#[cfg(windows)]
fn dg_host_a5_junction_to_repo_kept_repo_intact() {
    let fixture = setup("a5w");
    let link = fixture.data.join("worktrees").join("p").join("alias");
    let status = std::process::Command::new("cmd")
        .args([
            "/C",
            "mklink",
            "/J",
            link.to_str().unwrap(),
            fixture.repo.to_str().unwrap(),
        ])
        .status()
        .expect("mklink runs on Windows");
    assert!(status.success(), "junction is created");
    fixture
        .rig
        .agent_row("a5w", "RETIRED", Some(&link), Some(20), fixture.now);
    let worktrees = run_worktrees(&fixture, false);
    assert!(
        worktrees.removed.is_empty(),
        "nothing removed: {worktrees:?}"
    );
    assert!(
        worktrees.kept.iter().any(|kept| kept.path == link),
        "alias is listed kept: {worktrees:?}"
    );
    assert!(
        fixture.repo.join("seed.txt").is_file(),
        "project repo is intact"
    );
}

#[test]
fn dg_host_a6_reactivated_between_list_and_remove_kept_active() {
    let fixture = setup("a6");
    let path = add_tree(
        &fixture,
        "a6",
        "RETIRED",
        "wt",
        "wt-a6",
        TreeMode::CleanPushed,
        Some(20),
    );
    fixture
        .rig
        .0
        .lock()
        .unwrap()
        .flip_to_idle
        .insert("a6".into());
    let worktrees = run_worktrees(&fixture, false);
    assert!(
        worktrees.removed.is_empty(),
        "nothing removed: {worktrees:?}"
    );
    assert_eq!(
        kept_reason(&worktrees, &path),
        WorktreeKeptReason::AgentActive,
        "reactivated agent is kept"
    );
    assert!(path.is_dir(), "worktree is intact");
    assert!(
        fixture.rig.0.lock().unwrap().get_calls >= 1,
        "status is re-read through the AgentService"
    );
}

#[test]
fn dg_host_a7_dry_run_reports_same_list_removes_nothing() {
    let fixture = setup("a7");
    let path = add_tree(
        &fixture,
        "a7",
        "RETIRED",
        "wt",
        "wt-a7",
        TreeMode::CleanPushed,
        Some(20),
    );
    let dry = run_worktrees(&fixture, true);
    assert!(
        dry.removed.contains(&path),
        "dry run lists the removal: {dry:?}"
    );
    assert!(path.is_dir(), "dry run removes nothing");
    assert!(dry.bytes_before > 0, "dry run measures the tree: {dry:?}");
    assert_eq!(
        dry.bytes_after, 0,
        "dry run reports the bytes it would reclaim"
    );
    let wet = path.clone();
    let wet_result = run_worktrees(&fixture, false);
    let mut dry_list = dry.removed.clone();
    let mut wet_list = wet_result.removed.clone();
    dry_list.sort();
    wet_list.sort();
    assert_eq!(
        dry_list
            .iter()
            .map(|p| p.file_name().unwrap().to_owned())
            .collect::<Vec<_>>(),
        wet_list
            .iter()
            .map(|p| p.file_name().unwrap().to_owned())
            .collect::<Vec<_>>(),
        "dry run and actual run report the same removal list"
    );
    assert!(
        std::fs::symlink_metadata(&wet).is_err(),
        "actual run removes"
    );
}

#[test]
fn dg_host_a8_parse_include_cases() {
    assert_eq!(
        parse_prune_include(None).unwrap(),
        vec![
            PruneTarget::Data,
            PruneTarget::Images,
            PruneTarget::Worktrees,
            PruneTarget::Containers
        ],
        "None prunes everything"
    );
    assert_eq!(
        parse_prune_include(Some("data,worktrees")).unwrap(),
        vec![PruneTarget::Data, PruneTarget::Worktrees],
        "subset parses"
    );
    assert_eq!(
        parse_prune_include(Some("data,data,worktrees")).unwrap(),
        vec![PruneTarget::Data, PruneTarget::Worktrees],
        "duplicated names deduplicate in order"
    );
    for bad in ["", "frogs", "data,frogs", "data,,worktrees"] {
        let error = parse_prune_include(Some(bad)).unwrap_err();
        assert_eq!(
            error.code,
            ErrorCode::InvalidInput,
            "include {bad:?} is usage error"
        );
    }
}

#[test]
fn dg_host_a9_space_cjk_path_removed_like_h1() {
    let fixture = setup("a9");
    let name = "wt 空間 CJK";
    let path = add_tree(
        &fixture,
        "a9",
        "RETIRED",
        name,
        "wt-a9",
        TreeMode::CleanPushed,
        Some(20),
    );
    let worktrees = run_worktrees(&fixture, false);
    assert!(worktrees.removed.contains(&path), "removed: {worktrees:?}");
    assert!(
        std::fs::symlink_metadata(&path).is_err(),
        "worktree is gone"
    );
    assert!(branch_exists(&fixture.repo, "wt-a9"), "branch is kept");
}

fn git_check_ignore(worktree: &Path, target: &str) -> bool {
    wefton_testkit::git::command()
        .args(["check-ignore", "-q", target])
        .current_dir(worktree)
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

#[test]
fn dg_host_a10_dependency_dir_in_kept_tree_untouched() {
    let fixture = setup("a10");
    let kept = add_tree(
        &fixture,
        "a10k",
        "RETIRED",
        "wt-kept",
        "wt-a10k",
        TreeMode::Unmerged,
        Some(20),
    );
    let cache = kept.join("node_modules");
    std::fs::create_dir_all(&cache).unwrap();
    std::fs::write(cache.join("small.txt"), "x\n").unwrap();

    std::fs::write(fixture.repo.join(".gitignore"), "node_modules/\n").unwrap();
    assert!(
        !git_check_ignore(&kept, "node_modules/small.txt"),
        "repo-root rule does not reach the linked worktree"
    );
    std::fs::write(kept.join(".gitignore"), "node_modules/\n").unwrap();
    git(&kept, &["add", ".gitignore"]);
    git(&kept, &["commit", "-m", "ignore"]);
    assert!(
        git_check_ignore(&kept, "node_modules/small.txt"),
        "in-tree rule ignores the dependency dir"
    );

    std::fs::write(kept.join("dirty.txt"), "dirty\n").unwrap();
    assert!(
        !git_check_ignore(&kept, "dirty.txt"),
        "dirty file is not ignored"
    );
    let removable = add_tree(
        &fixture,
        "a10r",
        "RETIRED",
        "wt-gone",
        "wt-a10r",
        TreeMode::CleanPushed,
        Some(30),
    );
    let worktrees = run_worktrees(&fixture, false);
    assert_eq!(
        kept_reason(&worktrees, &kept),
        WorktreeKeptReason::UncommittedChanges,
        "dirty retired tree is kept for uncommitted changes"
    );
    assert!(
        git_check_ignore(&kept, "node_modules/small.txt"),
        "dependency dir is still ignored after the run"
    );
    assert!(
        cache.join("small.txt").is_file(),
        "dependency dir in the kept tree is untouched"
    );
    assert_eq!(
        std::fs::read_to_string(cache.join("small.txt")).unwrap(),
        "x\n",
        "dependency file content is untouched"
    );
    assert_eq!(
        std::fs::read_to_string(kept.join("dirty.txt")).unwrap(),
        "dirty\n",
        "dirty file in the kept tree is untouched"
    );
    assert!(
        worktrees.removed.contains(&removable),
        "removable tree goes whole: {worktrees:?}"
    );
    assert!(
        std::fs::symlink_metadata(&removable).is_err(),
        "removable tree is gone"
    );
    assert_eq!(worktrees.cache_records, 0, "no separate cache pass runs");
    assert_eq!(
        worktrees.cache_bytes_removed, 0,
        "no cache bytes are claimed"
    );
}

#[test]
fn dg_host_lock_contended_kept_state_unknown() {
    let fixture = setup("lock");
    let path = add_tree(
        &fixture,
        "lk",
        "RETIRED",
        "wt",
        "wt-lk",
        TreeMode::CleanPushed,
        Some(20),
    );
    fixture.rig.0.lock().unwrap().lock_fail = true;
    let worktrees = run_worktrees(&fixture, false);
    assert!(
        worktrees.removed.is_empty(),
        "nothing removed: {worktrees:?}"
    );
    assert_eq!(
        kept_reason(&worktrees, &path),
        WorktreeKeptReason::WorktreeStateUnknown,
        "contended lock keeps the tree"
    );
    assert!(path.is_dir(), "worktree is intact");
}

#[test]
fn dg_host_images_containers_report_inventory_skips() {
    let fixture = setup("skips");
    let request = host_request(
        &fixture,
        vec![PruneTarget::Images, PruneTarget::Containers],
        false,
    );
    let result = prune_host_resources(&fixture.rig, &fixture.rig, &Engine, &fixture.rig, &request)
        .expect("host prune runs");
    let Some(HostStepOutcome::Images(images)) = result.counts.get("images") else {
        panic!("images outcome is present");
    };
    assert_eq!(images.skipped, Some(HostStepSkip::ImageInventoryUnknown));
    let Some(HostStepOutcome::Containers(containers)) = result.counts.get("containers") else {
        panic!("containers outcome is present");
    };
    assert_eq!(
        containers.skipped,
        Some(HostStepSkip::ContainerInventoryUnknown)
    );
    assert!(
        !result.counts.contains_key("worktrees"),
        "worktrees not included"
    );
}

#[test]
fn dg_host_run_prune_fills_data_and_host() {
    let fixture = setup("prune");
    let path = add_tree(
        &fixture,
        "pr",
        "RETIRED",
        "wt",
        "wt-pr",
        TreeMode::CleanPushed,
        Some(20),
    );

    fixture.rig.0.lock().unwrap().no_boundary = true;
    let request = host_request(
        &fixture,
        vec![PruneTarget::Data, PruneTarget::Worktrees],
        false,
    );
    let result = run_maintenance_prune(&fixture.rig, &fixture.rig, &Engine, &fixture.rig, &request)
        .expect("prune runs");
    assert!(!result.dry_run, "dry_run echoes the request");
    let data = result.data.as_ref().expect("data pass fills its result");
    assert!(
        data.skipped.is_some(),
        "data pass reports its skip: {data:?}"
    );
    let host = result.host.as_ref().expect("host pass fills its result");
    let Some(HostStepOutcome::Worktrees(worktrees)) = host.counts.get("worktrees") else {
        panic!("worktrees outcome is present");
    };
    assert!(
        worktrees.removed.contains(&path),
        "host pass removes: {worktrees:?}"
    );
    assert!(
        std::fs::symlink_metadata(&path).is_err(),
        "worktree is gone"
    );
}

#[test]
fn dg_host_same_protected_path_alias_inside_and_separator() {
    let root = TempRoot::new("alias-unit");
    let protected = root.path().join("repo");
    std::fs::create_dir_all(&protected).unwrap();
    let rig = Rig::new();
    let direct = same_protected_path(rig.filesystem(), &protected, &protected).unwrap();
    assert!(direct, "equal paths are protected");
    let with_sep = PathBuf::from(format!(
        "{}{}",
        protected.display(),
        std::path::MAIN_SEPARATOR
    ));
    assert!(
        same_protected_path(rig.filesystem(), &with_sep, &protected).unwrap(),
        "trailing separators are ignored"
    );
    #[cfg(unix)]
    {
        let link = root.path().join("link");
        std::os::unix::fs::symlink(&protected, &link).unwrap();
        assert!(
            same_protected_path(rig.filesystem(), &link, &protected).unwrap(),
            "a symlink alias is the protected path"
        );
        let child = protected.join("child");
        std::fs::create_dir_all(&child).unwrap();
        assert!(
            same_protected_path(rig.filesystem(), &child, &protected).unwrap(),
            "a candidate inside the protected path is protected"
        );
        let outside = root.path().join("other");
        std::fs::create_dir_all(&outside).unwrap();
        assert!(
            !same_protected_path(rig.filesystem(), &outside, &protected).unwrap(),
            "an outside path is not protected"
        );
    }
}

#[test]
fn dg_host_registered() {
    let names: Vec<&str> = wefton_maintenance::ops_maintenance_steps::default_steps()
        .iter()
        .map(|step| step.name())
        .collect();
    assert_eq!(
        names.iter().filter(|name| **name == "worktrees").count(),
        1,
        "worktrees is registered exactly once: {names:?}"
    );
    assert!(
        names.contains(&"worktrees"),
        "names contain worktrees: {names:?}"
    );
}

#[test]
fn crmaint01_shared() {
    let fixture = setup("shared");
    let path = add_tree(
        &fixture,
        "owner",
        "RETIRED",
        "wt",
        "shared",
        TreeMode::CleanPushed,
        Some(20),
    );
    let bytes = real_tree_bytes(&path);
    fixture
        .rig
        .agent_row("peer", "RETIRED", Some(&path), Some(1), fixture.now);
    for _ in 0..2 {
        let result = run_worktrees(&fixture, false);
        assert!(path.exists() && result.removed.is_empty(), "{result:?}");
        assert_eq!(result.bytes_before, bytes);
        assert_eq!(result.records, 1);
        fixture.rig.0.lock().unwrap().agents.reverse();
    }
    fixture.rig.0.lock().unwrap().agents.pop();
    fixture
        .rig
        .agent_row("peer", "RETIRED", Some(&path), Some(20), fixture.now);
    fixture.rig.task_row("task", "peer", "ASSIGNED");
    assert!(run_worktrees(&fixture, false).removed.is_empty());
    fixture.rig.0.lock().unwrap().tasks.clear();
    fixture
        .rig
        .agent_row("late", "IDLE", Some(&path), None, fixture.now);
    {
        let mut memory = fixture.rig.0.lock().unwrap();
        memory.late_owner = memory.agents.pop();
    }
    assert!(run_worktrees(&fixture, false).removed.is_empty());
    fixture.rig.0.lock().unwrap().agents.pop();
    assert_eq!(run_worktrees(&fixture, false).removed, [path]);
}

#[test]
fn worktree_busy_follows_activity_and_unreadable_is_unknown() {
    let fixture = setup("busy-activity");
    let path = add_tree(
        &fixture,
        "seat",
        "IDLE",
        "wt",
        "wt-seat",
        TreeMode::CleanPushed,
        None,
    );
    let busy = || {
        run_worktrees(&fixture, true)
            .kept
            .iter()
            .find(|entry| entry.path == path)
            .unwrap()
            .busy
    };
    // The rig has no runs table. A failed read cannot establish idleness.
    assert_eq!(busy(), None);
    fixture.rig.0.lock().unwrap().records.insert(
        ("runner-running".into(), "p:seat".into()),
        StoredRecord {
            id: "p:seat".into(),
            version: 1,
            fields: Default::default(),
        },
    );
    assert_eq!(busy(), Some(true));
}

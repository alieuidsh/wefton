#[allow(dead_code)]
#[path = "dg_host/harness.rs"]
mod harness;
use harness::*;

use wefton_foundation::core_error::JsonNumber;

#[test]
fn dg_host_b1_lock_held_during_removal() {
    let fixture = setup("b1");
    let path = add_tree(
        &fixture,
        "b1",
        "RETIRED",
        "wt",
        "wt-b1",
        TreeMode::CleanPushed,
        Some(20),
    );
    let worktrees = run_worktrees(&fixture, false);
    assert!(worktrees.removed.contains(&path), "removed: {worktrees:?}");
    assert!(branch_exists(&fixture.repo, "wt-b1"), "branch is kept");
    let memory = fixture.rig.0.lock().unwrap();
    assert!(
        memory.removes_total >= 1,
        "a removal spawn ran while observed"
    );
    assert_eq!(
        memory.removes_unlocked, 0,
        "no removal ran without the lifecycle lock held"
    );
}

#[test]
fn dg_host_b1b_task_assigned_under_lock_kept_open() {
    let fixture = setup("b1b");
    let path = add_tree(
        &fixture,
        "b1b",
        "RETIRED",
        "wt",
        "wt-b1b",
        TreeMode::CleanPushed,
        Some(20),
    );

    fixture.rig.0.lock().unwrap().late_task_assignee = Some("b1b".into());
    let worktrees = run_worktrees(&fixture, false);
    assert_eq!(
        kept_reason(&worktrees, &path),
        WorktreeKeptReason::OpenTask,
        "task assigned after listing still blocks removal"
    );
    assert!(path.is_dir(), "worktree is intact");
    assert!(
        worktrees.removed.is_empty(),
        "nothing removed: {worktrees:?}"
    );
}

#[test]
fn dg_host_unreadable_assignee_first_seen_under_lock_keeps_the_tree() {
    let fixture = setup("late-invalid");
    let path = add_tree(
        &fixture,
        "late",
        "RETIRED",
        "wt",
        "wt-late",
        TreeMode::CleanPushed,
        Some(20),
    );
    fixture.rig.0.lock().unwrap().late_task_assignee = Some(String::new());
    let worktrees = run_worktrees(&fixture, false);
    assert_eq!(
        kept_reason(&worktrees, &path),
        WorktreeKeptReason::WorktreeStateUnknown
    );
    assert_eq!(worktrees.kept_tasks, BTreeSet::from(["t-late".into()]));
    assert!(worktrees.failed.is_empty() && worktrees.removed.is_empty());
    assert!(path.is_dir());
}

#[test]
fn dg_host_b2_large_worktree_days_accepted() {
    let fixture = setup("b2");
    let path = add_tree(
        &fixture,
        "b2",
        "RETIRED",
        "wt",
        "wt-b2",
        TreeMode::CleanPushed,
        Some(20),
    );
    let mut request = host_request(&fixture, vec![PruneTarget::Worktrees], false);
    request.project.policy = JsonValue::Object(
        [(
            "limits".into(),
            JsonValue::Object(
                [(
                    "retention".into(),
                    JsonValue::Object(
                        [(
                            "worktree_days".into(),
                            JsonValue::Number(JsonNumber::Unsigned(10000)),
                        )]
                        .into(),
                    ),
                )]
                .into(),
            ),
        )]
        .into(),
    );
    let result = prune_host_resources(&fixture.rig, &fixture.rig, &Engine, &fixture.rig, &request)
        .expect("owner-accepted worktree_days does not error");
    let Some(HostStepOutcome::Worktrees(worktrees)) = result.counts.get("worktrees") else {
        panic!("worktrees step outcome is present");
    };
    assert_eq!(
        kept_reason(worktrees, &path),
        WorktreeKeptReason::WithinRetentionPeriod,
        "20 days is within the 10000-day window"
    );
    assert!(path.is_dir(), "worktree is intact");
}

#[test]
fn dg_host_b3_failed_removal_recorded_and_continues() {
    let fixture = setup("b3");
    let first = add_tree(
        &fixture,
        "b3a",
        "RETIRED",
        "wt-one",
        "wt-b3a",
        TreeMode::CleanPushed,
        Some(20),
    );
    let second = add_tree(
        &fixture,
        "b3b",
        "RETIRED",
        "wt-two",
        "wt-b3b",
        TreeMode::CleanPushed,
        Some(20),
    );
    fixture.rig.0.lock().unwrap().fail_remove = Some(first.clone());
    let result = prune_host_resources(
        &fixture.rig,
        &fixture.rig,
        &Engine,
        &fixture.rig,
        &host_request(&fixture, vec![PruneTarget::Worktrees], false),
    )
    .expect("one failing removal does not abort the pass");
    let Some(HostStepOutcome::Worktrees(worktrees)) = result.counts.get("worktrees") else {
        panic!("worktrees step outcome is present");
    };
    assert!(
        worktrees.removed.contains(&second),
        "later candidate still removed: {worktrees:?}"
    );
    assert!(first.is_dir(), "failed tree is left in place");
    assert_eq!(worktrees.failed.len(), 1, "failure reported: {worktrees:?}");
    assert_eq!(worktrees.failed[0].path, first, "failure names the path");
    assert!(
        !worktrees.failed[0].reason.is_empty(),
        "failure names the reason"
    );
}

#[test]
fn dg_host_b4_removed_bytes_reclaimed() {
    let fixture = setup("b4");
    let gone = add_tree(
        &fixture,
        "b4r",
        "RETIRED",
        "wt-gone",
        "wt-b4r",
        TreeMode::CleanPushed,
        Some(20),
    );
    let kept = add_tree(
        &fixture,
        "b4k",
        "RETIRED",
        "wt-kept",
        "wt-b4k",
        TreeMode::Dirty,
        Some(20),
    );
    let gone_size = real_tree_bytes(&gone);
    assert!(gone_size > 0, "removed tree is populated");
    let worktrees = run_worktrees(&fixture, false);
    assert!(
        worktrees.removed.contains(&gone),
        "populated tree removed: {worktrees:?}"
    );
    assert_eq!(
        kept_reason(&worktrees, &kept),
        WorktreeKeptReason::UncommittedChanges,
        "dirty tree is kept"
    );
    assert!(
        worktrees.bytes_before > worktrees.bytes_after,
        "removal reclaims bytes: {worktrees:?}"
    );
    assert_eq!(
        worktrees.bytes_before - worktrees.bytes_after,
        gone_size,
        "the difference equals the removed tree size"
    );
    assert!(
        worktrees.bytes_after > 0,
        "the kept tree counts in both totals"
    );
}

#[test]
fn dg_host_b5_prune_measures_worktree_bytes() {
    let fixture = setup("b5");
    let path = add_tree(
        &fixture,
        "b5",
        "RETIRED",
        "wt",
        "wt-b5",
        TreeMode::CleanPushed,
        Some(20),
    );
    let mut request = host_request(
        &fixture,
        vec![PruneTarget::Data, PruneTarget::Worktrees],
        false,
    );
    request.project.policy = JsonValue::Object(
        [(
            "limits".into(),
            JsonValue::Object(
                [(
                    "retention".into(),
                    JsonValue::Object(
                        [
                            (
                                "run_log_days".into(),
                                JsonValue::Number(JsonNumber::Unsigned(14)),
                            ),
                            (
                                "temp_days".into(),
                                JsonValue::Number(JsonNumber::Unsigned(14)),
                            ),
                            (
                                "reports_days".into(),
                                JsonValue::Number(JsonNumber::Unsigned(90)),
                            ),
                            (
                                "reports_max_mb".into(),
                                JsonValue::Number(JsonNumber::Unsigned(200)),
                            ),
                            (
                                "review_copies_retained_days".into(),
                                JsonValue::Number(JsonNumber::Unsigned(14)),
                            ),
                            (
                                "review_copies_retained_max_mb".into(),
                                JsonValue::Number(JsonNumber::Unsigned(2048)),
                            ),
                        ]
                        .into(),
                    ),
                )]
                .into(),
            ),
        )]
        .into(),
    );
    let result = run_maintenance_prune(&fixture.rig, &fixture.rig, &Engine, &fixture.rig, &request)
        .expect("prune runs");
    assert!(!result.dry_run, "dry_run echoes the request");
    let data = result.data.as_ref().expect("data pass fills its result");
    assert!(data.skipped.is_none(), "data pass runs for real: {data:?}");
    assert!(
        data.counts.values().all(|count| count.records == 0),
        "fixture holds nothing to prune: {data:?}"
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
        worktrees.bytes_before > 0,
        "bytes_before measures the removed tree: {worktrees:?}"
    );
    assert_eq!(
        worktrees.bytes_after, 0,
        "a fully removed pass leaves nothing behind"
    );
    assert_eq!(
        worktrees.bytes_before - worktrees.bytes_after,
        worktrees.bytes_before,
        "the reclaimed amount equals the measured tree"
    );
    assert!(
        !worktrees.bound_reached,
        "small trees stay within the walk budget"
    );
}

#[test]
fn dg_host_b6_bounded_walk_reports_lower_bound() {
    let fixture = setup("b6");
    let big = add_tree(
        &fixture,
        "b6b",
        "RETIRED",
        "wt-big",
        "wt-b6b",
        TreeMode::Dirty,
        Some(20),
    );
    for index in 0..11_000 {
        std::fs::write(big.join(format!("f{index:05}")), "12345678").unwrap();
    }
    let sparse = add_tree(
        &fixture,
        "b6s",
        "RETIRED",
        "wt-sparse",
        "wt-b6s",
        TreeMode::Dirty,
        Some(20),
    );
    std::fs::write(sparse.join(".gitignore"), "big.bin\n").unwrap();
    let large = sparse.join("big.bin");
    let backing = std::fs::File::create(&large).unwrap();
    backing.set_len(4_u64 << 30).unwrap();
    drop(backing);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&large, std::fs::Permissions::from_mode(0o000)).unwrap();
    }
    let worktrees = run_worktrees(&fixture, false);
    assert!(
        worktrees.bound_reached,
        "the entry cap stops the big walk: {worktrees:?}"
    );
    assert!(
        worktrees.bytes_before >= 4_u64 << 30,
        "the large file is measured by metadata: {worktrees:?}"
    );
    assert_eq!(
        kept_reason(&worktrees, &big),
        WorktreeKeptReason::UncommittedChanges,
        "the over-budget tree is kept, not deleted"
    );
    assert_eq!(
        kept_reason(&worktrees, &sparse),
        WorktreeKeptReason::UncommittedChanges,
        "the large-file tree is kept, not deleted"
    );
    assert!(big.is_dir(), "kept trees are untouched");
    assert!(sparse.is_dir(), "kept trees are untouched");
    assert!(
        worktrees.removed.is_empty(),
        "nothing removed: {worktrees:?}"
    );
    assert_eq!(
        worktrees.bytes_after, worktrees.bytes_before,
        "nothing removed, nothing reclaimed"
    );
}

use wefton_maintenance::ops_cleanup::{LeftoverKind, RemovalRequest, remove_retired_leftovers};

/// `maintenance --force` over a retired dirty worktree keeps the
/// uncommitted work in the project repository first, says where, and
/// only then removes the worktree. Real git, real filesystem: the kept
/// ref must carry the exact uncommitted bytes.
#[test]
fn w33_force_keeps_dirty_worktree_before_removal() {
    let fixture = setup("w33-keep");
    // No container records: the cleanup may judge the worktree itself.
    std::fs::create_dir_all(fixture.data.join("sandbox-hosts").join("containers")).unwrap();
    fixture
        .rig
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: "p".to_string(),
                fields: BTreeMap::from([
                    ("name".into(), string("project")),
                    ("repo".into(), string(fixture.repo.to_str().unwrap())),
                ]),
            },
        )
        .expect("project row is stored");
    let agent = format!("agent_{}", "b".repeat(32));
    let path = add_tree(
        &fixture,
        &agent,
        "RETIRED",
        "wt",
        "wt-keep",
        TreeMode::Dirty,
        Some(20),
    );
    std::fs::write(path.join("uncommitted-new.txt"), "new uncommitted work\n").unwrap();
    // The committed work is pushed; only the working tree is dirty.
    mark_remote_contains_head(&path, "wt-keep");
    fixture
        .rig
        .store()
        .insert(
            "agents",
            &InsertRecord {
                id: agent.clone(),
                fields: BTreeMap::from([
                    ("status".into(), string("RETIRED")),
                    ("projectId".into(), string("p")),
                    ("name".into(), string(&agent)),
                    ("worktree".into(), string(path.to_str().unwrap())),
                ]),
            },
        )
        .expect("agent row is stored");
    fixture.rig.0.lock().unwrap().serve_store_lists = true;
    let request = RemovalRequest {
        data_dir: fixture.data.clone(),
        project_id: None,
        actor: "human:owner".into(),
        force: true,
        agent_ids: None,
        kinds: vec![LeftoverKind::Worktree],
        now: fixture.now,
    };
    let result = remove_retired_leftovers(&fixture.rig, &fixture.rig, None, &fixture.rig, &request)
        .expect("cleanup runs");
    assert_eq!(result.failed, 0, "result: {result:?}");
    assert!(result.skipped.is_empty(), "result: {result:?}");
    assert_eq!(result.removed.len(), 1, "result: {result:?}");
    let removed = &result.removed[0];
    assert_eq!(removed.kept.len(), 1, "one kept ref: {removed:?}");
    let kept = &removed.kept[0];
    assert!(
        kept.starts_with("refs/wefton/kept/"),
        "kept under the wefton prefix: {kept}"
    );
    assert!(!path.exists(), "the worktree folder is gone");
    // The kept snapshot carries the exact uncommitted bytes: the
    // modified tracked file and the untracked one alike.
    assert_eq!(
        git(&fixture.repo, &["show", &format!("{kept}:work.txt")]),
        "dirty\n"
    );
    assert_eq!(
        git(
            &fixture.repo,
            &["show", &format!("{kept}:uncommitted-new.txt")]
        ),
        "new uncommitted work\n"
    );
    assert!(branch_exists(&fixture.repo, "wt-keep"), "branch is kept");
    let audit: String = fixture
        .rig
        .0
        .lock()
        .unwrap()
        .audit_events
        .iter()
        .map(|event| format!("{event:?}"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        audit.contains("cleanup.outcome") && audit.contains(kept),
        "the audit outcome names the kept ref: {audit}"
    );
}

/// A failed removal can already have deleted files. The recovery
/// snapshot must survive independently of the state of the folder.
#[cfg(target_os = "linux")]
#[test]
fn failed_removal_preserves_and_reports_kept_ref() {
    use std::os::unix::fs::PermissionsExt as _;

    let fixture = setup("r3-nokeep");
    std::fs::create_dir_all(fixture.data.join("sandbox-hosts").join("containers")).unwrap();
    fixture
        .rig
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: "p".to_string(),
                fields: std::collections::BTreeMap::from([
                    ("name".into(), string("project")),
                    ("repo".into(), string(fixture.repo.to_str().unwrap())),
                ]),
            },
        )
        .expect("project row is stored");
    let agent = format!("agent_{}", "b".repeat(32));
    let path = add_tree(
        &fixture,
        &agent,
        "RETIRED",
        "wt",
        "wt-nokeep",
        TreeMode::Dirty,
        Some(20),
    );
    std::fs::write(path.join("uncommitted-new.txt"), "new uncommitted work\n").unwrap();
    mark_remote_contains_head(&path, "wt-nokeep");
    fixture
        .rig
        .store()
        .insert(
            "agents",
            &InsertRecord {
                id: agent.clone(),
                fields: std::collections::BTreeMap::from([
                    ("status".into(), string("RETIRED")),
                    ("projectId".into(), string("p")),
                    ("name".into(), string(&agent)),
                    ("worktree".into(), string(path.to_str().unwrap())),
                ]),
            },
        )
        .expect("agent row is stored");
    // The worktree folder cannot be removed: the keep succeeds, the
    // removal fails after the snapshot has been verified.
    let mut permissions = std::fs::metadata(&path).unwrap().permissions();
    permissions.set_mode(0o500);
    std::fs::set_permissions(&path, permissions).unwrap();
    fixture.rig.0.lock().unwrap().serve_store_lists = true;
    let request = RemovalRequest {
        data_dir: fixture.data.clone(),
        project_id: None,
        actor: "human:owner".into(),
        force: true,
        agent_ids: None,
        kinds: vec![LeftoverKind::Worktree],
        now: fixture.now,
    };
    let result = remove_retired_leftovers(&fixture.rig, &fixture.rig, None, &fixture.rig, &request)
        .expect("cleanup runs");
    let mut permissions = std::fs::metadata(&path).unwrap().permissions();
    permissions.set_mode(0o700);
    std::fs::set_permissions(&path, permissions).unwrap();
    assert_eq!(result.failed, 1, "result: {result:?}");
    assert!(path.is_dir(), "the failed worktree folder stays");
    assert!(
        std::fs::read_to_string(path.join("uncommitted-new.txt")).unwrap()
            == "new uncommitted work\n"
    );
    assert!(result.removed.is_empty());
    assert_eq!(result.failed_kept.len(), 1);
    let kept = &result.failed_kept[0];
    assert!(kept.starts_with("refs/wefton/kept/"));
    assert_eq!(
        git(
            &fixture.repo,
            &["show", &format!("{kept}:uncommitted-new.txt")]
        ),
        "new uncommitted work\n"
    );
    assert!(
        fixture
            .rig
            .0
            .lock()
            .unwrap()
            .audit_events
            .iter()
            .any(|event| {
                let text = format!("{event:?}");
                text.contains("cleanup.outcome")
                    && text.contains("failed")
                    && text.contains(kept)
                    && text.contains("restore")
            })
    );
}

/// A keep that fails stages nothing: the worktree's
/// index and status are exactly as found.
#[cfg(target_os = "linux")]
#[test]
fn personask_r3_failed_keep_leaves_index_untouched() {
    let fixture = setup("r3-index");
    std::fs::create_dir_all(fixture.data.join("sandbox-hosts").join("containers")).unwrap();
    fixture
        .rig
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: "p".to_string(),
                fields: std::collections::BTreeMap::from([
                    ("name".into(), string("project")),
                    ("repo".into(), string(fixture.repo.to_str().unwrap())),
                ]),
            },
        )
        .expect("project row is stored");
    // The project repository row points at a folder that holds none:
    // the keep fails at its ref write, after staging.
    let agent = format!("agent_{}", "c".repeat(32));
    let path = add_tree(
        &fixture,
        &agent,
        "RETIRED",
        "wt",
        "wt-index",
        TreeMode::Dirty,
        Some(20),
    );
    std::fs::write(path.join("uncommitted-new.txt"), "new uncommitted work\n").unwrap();
    mark_remote_contains_head(&path, "wt-index");
    fixture
        .rig
        .store()
        .insert(
            "agents",
            &InsertRecord {
                id: agent.clone(),
                fields: std::collections::BTreeMap::from([
                    ("status".into(), string("RETIRED")),
                    ("projectId".into(), string("p")),
                    ("name".into(), string(&agent)),
                    ("worktree".into(), string(path.to_str().unwrap())),
                ]),
            },
        )
        .expect("agent row is stored");
    // Fail the keep's ref write without breaking git reads: the refs
    // folder goes read-only, so staging, the tree and the commit all
    // succeed and only the update-ref fails. (Swapping the whole
    // repository would orphan the linked worktree, so even reading
    // its index would fail before the keep runs.)
    use std::os::unix::fs::PermissionsExt as _;
    let refs = fixture.repo.join(".git").join("refs");
    let mut permissions = std::fs::metadata(&refs).unwrap().permissions();
    permissions.set_mode(0o500);
    std::fs::set_permissions(&refs, permissions).unwrap();
    let cached_before = git(&path, &["diff", "--cached", "--name-only"]);
    let status_before = git(&path, &["status", "--porcelain"]);
    fixture.rig.0.lock().unwrap().serve_store_lists = true;
    let request = RemovalRequest {
        data_dir: fixture.data.clone(),
        project_id: None,
        actor: "human:owner".into(),
        force: true,
        agent_ids: None,
        kinds: vec![LeftoverKind::Worktree],
        now: fixture.now,
    };
    let _ = remove_retired_leftovers(&fixture.rig, &fixture.rig, None, &fixture.rig, &request);
    let cached_after = git(&path, &["diff", "--cached", "--name-only"]);
    let status_after = git(&path, &["status", "--porcelain"]);
    let mut permissions = std::fs::metadata(&refs).unwrap().permissions();
    permissions.set_mode(0o700);
    std::fs::set_permissions(&refs, permissions).unwrap();
    assert_eq!(
        (cached_before, status_before),
        (cached_after, status_after),
        "a failed keep stages nothing"
    );
    assert!(path.is_dir(), "the worktree stays");
}

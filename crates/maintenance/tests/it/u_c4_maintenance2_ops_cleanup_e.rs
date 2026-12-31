use super::cleanup_rig::{Rig, id, item_events, state_item};
use std::path::Path;
use wefton_maintenance::ops_cleanup::*;

#[test]
fn f4_remove_skips_agent_reactivated_after_listing() {
    let rig = Rig::fixture();
    rig.0.lock().unwrap().reactivate = true;
    let result = rig.remove(vec![LeftoverKind::State], false);
    assert_eq!(result.removed, vec![]);
    assert_eq!(
        result.skipped,
        vec![SkippedLeftover {
            item: state_item('a', "runtime", 33),
            reason: CleanupSkipReason::NotOwnedByRetiredAgent
        }]
    );
    assert_eq!(result.failed, 0);
    let m = rig.0.lock().unwrap();
    assert!(m.directories.contains(&Rig::state_path('a', "runtime")));
    assert!(
        item_events(&m.events).is_empty(),
        "no per-item audit appends"
    );
    assert!(
        m.log
            == vec![
                format!("lock:{}", id('a')),
                format!("read:{}", id('a')),
                format!("release:{}", id('a'))
            ],
        "reactivation is observed under lifecycle lock"
    );
}

#[test]
fn f4_git_remove_plain_argv() {
    let rig = Rig::fixture();
    let repo = Path::new("repository space");
    let path = Path::new("worktree space");
    assert_eq!(remove_git_worktree(&rig, repo, path, false), Ok(()));
    assert!(
        rig.0.lock().unwrap().calls
            == vec![
                (
                    "git".into(),
                    vec![
                        "-C".into(),
                        "worktree space".into(),
                        "status".into(),
                        "--porcelain".into()
                    ]
                ),
                (
                    "git".into(),
                    vec![
                        "-C".into(),
                        "repository space".into(),
                        "worktree".into(),
                        "remove".into(),
                        "--force".into(),
                        "worktree space".into()
                    ]
                )
            ],
        "plain argv preserves argument boundaries"
    );
}

#[test]
fn f4_git_remove_force_argv() {
    let rig = Rig::fixture();
    assert_eq!(
        remove_git_worktree(
            &rig,
            Path::new("repository space"),
            Path::new("worktree space"),
            true
        ),
        Ok(())
    );
    assert!(
        rig.0.lock().unwrap().calls
            == vec![(
                "git".into(),
                vec![
                    "-C".into(),
                    "repository space".into(),
                    "worktree".into(),
                    "remove".into(),
                    "--force".into(),
                    "worktree space".into()
                ]
            )],
        "force argv inserts only the force flag"
    );
}

#[test]
fn f4_git_remove_keeps_branch() {
    let rig = Rig::fixture();
    rig.worktrees();
    let before = rig.0.lock().unwrap().branches.clone();
    assert_eq!(
        remove_git_worktree(
            &rig,
            Path::new("repo"),
            &Path::new("data").join("worktrees").join("a"),
            false
        ),
        Ok(())
    );
    let m = rig.0.lock().unwrap();
    assert!(
        m.calls
            == vec![
                (
                    "git".into(),
                    vec![
                        "-C".into(),
                        Path::new("data")
                            .join("worktrees")
                            .join("a")
                            .to_str()
                            .unwrap()
                            .replace('\\', "/"),
                        "status".into(),
                        "--porcelain".into()
                    ]
                ),
                (
                    "git".into(),
                    vec![
                        "-C".into(),
                        "repo".into(),
                        "worktree".into(),
                        "remove".into(),
                        "--force".into(),
                        Path::new("data")
                            .join("worktrees")
                            .join("a")
                            .to_str()
                            .unwrap()
                            .into()
                    ]
                )
            ],
        "one status check and one removal call, no branch deletion"
    );
    assert_eq!(m.branches, before);
}

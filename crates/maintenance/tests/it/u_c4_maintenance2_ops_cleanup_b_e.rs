use super::cleanup_rig::{Rig, id, state_item, string};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use wefton_foundation::core_error::JsonValue;
use wefton_maintenance::ops_cleanup::*;

#[test]
fn edge_worktree_missing_repo() {
    let rig = Rig::fixture();
    rig.worktrees();
    rig.0.lock().unwrap().records.get_mut("projects").unwrap()[0]
        .fields
        .remove("repo");
    let listing = rig.list(vec![LeftoverKind::Worktree]);
    assert_eq!(listing.leftovers, vec![]);
    assert_eq!(
        listing
            .skipped
            .iter()
            .map(|s| (s.item.agent_id.clone(), s.reason.clone()))
            .collect::<Vec<_>>(),
        vec![
            (Some(id('a')), CleanupSkipReason::NoProjectRepo),
            (Some(id('b')), CleanupSkipReason::NoProjectRepo),
            (Some(id('c')), CleanupSkipReason::NoProjectRepo)
        ]
    );
}

#[test]
fn edge_worktree_git_unavailable() {
    let rig = Rig::fixture();
    rig.worktrees();
    rig.0.lock().unwrap().process_failure = true;
    let listing = rig.list(vec![LeftoverKind::Worktree]);
    assert_eq!(listing.leftovers, vec![]);
    assert_eq!(
        listing
            .skipped
            .iter()
            .map(|s| (s.item.agent_id.clone(), s.reason.clone()))
            .collect::<Vec<_>>(),
        vec![
            (Some(id('a')), CleanupSkipReason::NotAGitWorktree),
            (Some(id('b')), CleanupSkipReason::NotAGitWorktree),
            (Some(id('c')), CleanupSkipReason::NotAGitWorktree)
        ]
    );
}

#[test]
fn edge_remove_missing_data() {
    let rig = Rig::fixture();
    rig.0.lock().unwrap().directories.remove(Path::new("data"));
    let result = rig.remove(vec![LeftoverKind::State], false);
    assert_eq!(result.removed, vec![]);
    assert_eq!(result.skipped, vec![]);
    assert_eq!(result.failed, 0);
}

#[test]
fn edge_stored_agent_status() {
    for value in [
        None,
        Some(string("")),
        Some(string("   ")),
        Some(string("UNKNOWN")),
        Some(string("未知")),
        Some(JsonValue::Number(
            wefton_foundation::core_error::JsonNumber::Unsigned(0),
        )),
        Some(JsonValue::Number(
            wefton_foundation::core_error::JsonNumber::Signed(-1),
        )),
        Some(JsonValue::Object(BTreeMap::new())),
        Some(JsonValue::Array(vec![string("RETIRED"), string("RETIRED")])),
    ] {
        let rig = Rig::fixture();
        {
            let mut m = rig.0.lock().unwrap();
            let fields = &mut m.records.get_mut("agents").unwrap()[0].fields;
            if let Some(v) = value {
                fields.insert("status".into(), v);
            } else {
                fields.remove("status");
            }
        }
        let listing = rig.list(vec![LeftoverKind::State]);
        assert_eq!(listing.leftovers, vec![]);
        assert_eq!(listing.skipped, vec![]);
        assert!(
            rig.0
                .lock()
                .unwrap()
                .directories
                .contains(&Rig::state_path('a', "runtime"))
        );
    }
}

#[test]
fn edge_stored_agent_extra_field() {
    let rig = Rig::fixture();
    rig.0.lock().unwrap().records.get_mut("agents").unwrap()[0]
        .fields
        .insert("futureField".into(), string("unknown"));
    assert_eq!(
        rig.list(vec![LeftoverKind::State]).leftovers,
        vec![state_item('a', "runtime", 33)]
    );
}

#[test]
fn edge_stored_agent_no_worktree() {
    for value in [
        None,
        Some(string("")),
        Some(string("   ")),
        Some(string("未知")),
        Some(JsonValue::Object(BTreeMap::new())),
        Some(JsonValue::Number(
            wefton_foundation::core_error::JsonNumber::Signed(-1),
        )),
        Some(JsonValue::Number(
            wefton_foundation::core_error::JsonNumber::Unsigned(0),
        )),
        Some(JsonValue::Array(vec![string("x"), string("x")])),
    ] {
        let rig = Rig::fixture();
        rig.worktrees();
        {
            let mut m = rig.0.lock().unwrap();
            let fields = &mut m.records.get_mut("agents").unwrap()[0].fields;
            if let Some(v) = value {
                fields.insert("worktree".into(), v);
            } else {
                fields.remove("worktree");
            }
        }
        let listing = rig.list(vec![LeftoverKind::Worktree]);
        assert_eq!(
            listing
                .leftovers
                .iter()
                .map(|i| i.agent_id.clone())
                .collect::<Vec<_>>(),
            vec![Some(id('b'))]
        );
        assert_eq!(listing.skipped, vec![]);
    }
}

#[test]
fn edge_worktree_repo_alias() {
    let rig = Rig::fixture();
    rig.worktrees();
    let path = Path::new("data").join("worktrees").join("a");
    rig.0
        .lock()
        .unwrap()
        .links
        .insert(path, PathBuf::from("repo"));
    let listing = rig.list(vec![LeftoverKind::Worktree]);
    assert_eq!(
        listing
            .leftovers
            .iter()
            .map(|i| i.agent_id.clone())
            .collect::<Vec<_>>(),
        vec![Some(id('b'))]
    );
    assert_eq!(
        listing
            .skipped
            .iter()
            .map(|s| (s.item.agent_id.clone(), s.reason.clone()))
            .collect::<Vec<_>>(),
        vec![(Some(id('a')), CleanupSkipReason::ProjectRepo)]
    );
}

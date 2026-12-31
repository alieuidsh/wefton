use super::cleanup_rig::{Rig, assert_state_removal, display_listing, id, state_item, string};
use wefton_foundation::core_error::ErrorCode;
use wefton_maintenance::ops_cleanup::*;

#[test]
fn edge_state_only_without_process() {
    let rig = Rig::fixture();
    rig.0.lock().unwrap().process_failure = true;
    assert_eq!(
        rig.list(vec![LeftoverKind::State]).leftovers,
        vec![state_item('a', "runtime", 33)]
    );
    let result = rig.remove(vec![LeftoverKind::State], false);
    assert_state_removal(&result, state_item('a', "runtime", 33));
    assert_eq!(rig.0.lock().unwrap().calls, vec![]);
}

#[test]
fn edge_remove_unicode_human() {
    let rig = Rig::fixture();
    let mut request = rig.request(vec![LeftoverKind::State], false);
    request.actor = "human:人".into();
    let result = remove_retired_leftovers(&rig, &rig, None, &rig, &request).unwrap();
    assert_state_removal(&result, state_item('a', "runtime", 33));
    assert!(
        result.removed
            == vec![RemovedLeftover {
                item: state_item('a', "runtime", 33),
                branch: None,
                kept: vec![],
            }],
        "exact removed item"
    );
    assert!(
        result.removed
            == vec![RemovedLeftover {
                item: state_item('a', "runtime", 33),
                branch: None,
                kept: vec![],
            }],
        "exact removed count"
    );
}

#[test]
fn edge_format_collections() {
    let mut listing = display_listing();
    let baseline = format_leftovers(&listing, "C");
    for value in ["", "   ", "未知"] {
        let mut label = RetiredAgentLabel {
            agent_id: value.into(),
            agent_name: Some(value.into()),
            project_id: Some(value.into()),
            runtime: Some(value.into()),
            retired_at: Some(value.into()),
        };
        listing.agents = vec![label.clone(), label.clone()];
        listing.leftovers[0].runtime = Some(value.into());
        listing.leftovers[0].repo = Some(value.into());
        listing.leftovers[0].agent_ids = vec![value.into(), value.into()];
        assert!(
            format_leftovers(&listing, "C") == baseline,
            "owner metadata does not alter display"
        );
        label.agent_name = None;
        label.project_id = None;
        label.runtime = None;
        label.retired_at = None;
        listing.agents = vec![label];
        assert!(
            format_leftovers(&listing, "C") == baseline,
            "optional owner metadata does not alter display"
        );
    }
    listing.leftovers[0].runtime = None;
    listing.leftovers[0].repo = None;
    listing.leftovers[0].agent_ids.clear();
    assert!(
        format_leftovers(&listing, "C") == baseline,
        "absent unused item metadata"
    );
    listing.leftovers.push(listing.leftovers[0].clone());
    let lines = format_leftovers(&listing, "C");
    assert!(lines[1] == lines[2], "formatter preserves duplicate items");
    listing = display_listing();
    listing.skipped = vec![
        SkippedLeftover {
            item: listing.leftovers[0].clone(),
            reason: CleanupSkipReason::Dirty
        };
        2
    ];
    let lines = format_leftovers(&listing, "C");
    assert!(
        lines[3] == lines[4],
        "formatter preserves duplicate skipped items"
    );
}

#[test]
fn edge_format_item_fields() {
    for value in ["", "   ", "未知"] {
        let mut listing = display_listing();
        let item = &mut listing.leftovers[0];
        item.agent_id = Some(value.into());
        item.agent_name = None;
        item.path = Some(value.into());
        assert!(
            format_leftovers(&listing, "C")[1]
                == format!("  {value} ({value}): state folder {value} (33 B)"),
            "item id and path text"
        );
        listing.leftovers[0].kind = LeftoverKind::Volume;
        listing.leftovers[0].name = Some(value.into());
        listing.leftovers[0].run_scoped = Some(true);
        assert!(
            format_leftovers(&listing, "C")[1]
                == format!(
                    "  {value} ({value}): state volume {value} (one-run reviewer home) (size not measured)"
                ),
            "volume name text"
        );
        listing.leftovers[0].run_scoped = Some(false);
        assert!(
            format_leftovers(&listing, "C")[1]
                == format!("  {value} ({value}): state volume {value} (size not measured)"),
            "volume flag false"
        );
        listing.leftovers[0].kind = LeftoverKind::Container;
        listing.leftovers[0].project_id = Some(value.into());
        assert!(
            format_leftovers(&listing, "C")[1]
                == format!("  project {value}: verification container {value}"),
            "container project text"
        );
    }
    let mut listing = display_listing();
    listing.leftovers[0].kind = LeftoverKind::Worktree;
    listing.leftovers[0].dirty = Some(true);
    let lines = format_leftovers(&listing, "C");
    assert!(
        lines[1].ends_with(" (uncommitted changes)"),
        "dirty worktree text"
    );
    assert!(
        lines[3]
            == "Note: 1 worktree(s) have uncommitted changes and are kept unless --force is added; --force keeps them first under refs/wefton/kept/ in the project repository and names the kept ref.",
        "dirty worktree note"
    );
    listing.leftovers[0].dirty = Some(false);
    assert!(
        format_leftovers(&listing, "C")[1]
            == format!(
                "  a ({}): worktree {}",
                id('a'),
                Rig::state_path('a', "runtime").display()
            ),
        "clean worktree text"
    );
}

#[test]
fn edge_format_totals() {
    for n in [0, 1, u64::MAX - 1, u64::MAX] {
        let mut listing = display_listing();
        listing.totals.count = n;
        listing.totals.bytes = n;
        assert!(
            format_leftovers(&listing, "C")[2]
                == format!(
                    "Total: {n} item(s), {} in state folders.",
                    if n == 0 {
                        "0 B"
                    } else if n == 1 {
                        "1 B"
                    } else {
                        "16777216.0 TB"
                    }
                ),
            "exact total text"
        );
    }
}

#[test]
fn edge_project_id_rejected() {
    for (name, project_id) in [
        ("edge_project_empty", ""),
        ("edge_project_whitespace", "   "),
        ("edge_project_unknown", "未知"),
    ] {
        let rig = Rig::fixture();
        let mut query = rig.query(vec![LeftoverKind::State]);
        query.project_id = Some(project_id.into());
        let error = match list_retired_leftovers(&rig, &rig, None, &query) {
            Err(error) => error,
            Ok(listing) => panic!("{name}: expected list to fail, got {listing:?}"),
        };
        assert_eq!(error.code, ErrorCode::NotFound, "list error for {name}");
        assert!(
            error.details.get("reason") == Some(&string("project_not_found")),
            "unknown project reason for case {name}"
        );
        let mut request = rig.request(vec![LeftoverKind::State], false);
        request.project_id = query.project_id;
        let error = match remove_retired_leftovers(&rig, &rig, None, &rig, &request) {
            Err(error) => error,
            Ok(result) => panic!("{name}: expected removal to fail, got {result:?}"),
        };
        assert_eq!(error.code, ErrorCode::NotFound, "removal error for {name}");
        assert!(
            error.details.get("reason") == Some(&string("project_not_found")),
            "unknown project reason for case {name}"
        );
    }
}

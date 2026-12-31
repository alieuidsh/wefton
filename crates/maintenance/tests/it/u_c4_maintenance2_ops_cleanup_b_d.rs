use super::cleanup_rig::{Rig, assert_state_removal, display_listing, id, state_item, string};
use wefton_foundation::core_error::ErrorCode;
use wefton_maintenance::ops_cleanup::*;

#[test]
fn edge_actor_rejected() {
    for (name, actor) in [
        ("edge_actor_empty", ""),
        ("edge_actor_whitespace", "   "),
        ("edge_actor_empty_name", "human:"),
    ] {
        let rig = Rig::fixture();
        let mut request = rig.request(vec![LeftoverKind::State], false);
        request.actor = actor.into();
        let error = match remove_retired_leftovers(&rig, &rig, None, &rig, &request) {
            Err(error) => error,
            Ok(result) => panic!("{name}: expected removal to fail, got {result:?}"),
        };
        assert_eq!(error.code, ErrorCode::Forbidden, "removal error for {name}");
        assert!(
            error.details.get("reason") == Some(&string("leader_required")),
            "human-only reason for case {name}"
        );
        assert_eq!(rig.0.lock().unwrap().reads, 0, "store reads for {name}");
    }
}

#[test]
fn edge_known_project_control() {
    let rig = Rig::fixture();
    let mut query = rig.query(vec![LeftoverKind::State]);
    query.project_id = Some("p".into());
    assert_eq!(
        list_retired_leftovers(&rig, &rig, None, &query)
            .unwrap()
            .leftovers,
        vec![state_item('a', "runtime", 33)]
    );
    let mut request = rig.request(vec![LeftoverKind::State], false);
    request.project_id = Some("p".into());
    assert_state_removal(
        &remove_retired_leftovers(&rig, &rig, None, &rig, &request).unwrap(),
        state_item('a', "runtime", 33),
    );
}

#[test]
fn edge_format_optional_fields() {
    let mut listing = display_listing();
    listing.leftovers[0].kind = LeftoverKind::Volume;
    assert!(
        format_leftovers(&listing, "C")[1]
            == format!("  a ({}): state volume null (size not measured)", id('a')),
        "absent volume name and one-run flag"
    );
    listing.leftovers[0].kind = LeftoverKind::Container;
    listing.leftovers[0].project_id = None;
    assert!(
        format_leftovers(&listing, "C")[1] == "  project null: verification container null",
        "absent container labels"
    );
    listing = display_listing();
    for bytes in [u64::MAX - 1, u64::MAX] {
        listing.leftovers[0].bytes = Some(bytes);
        assert!(
            format_leftovers(&listing, "C")[1].ends_with("(16777216.0 TB)"),
            "largest byte count formats safely"
        );
    }
    listing.leftovers[0].bytes = Some(33);
    listing.leftovers[0].path = None;
    assert!(
        format_leftovers(&listing, "C")[1]
            == format!("  a ({}): state folder null (33 B)", id('a')),
        "absent path text"
    );
}

#[test]
fn edge_format_all_skip_reasons() {
    for (reason, expected) in [
        (
            CleanupSkipReason::NotOwnedByRetiredAgent,
            "not_owned_by_retired_agent",
        ),
        (CleanupSkipReason::OutsideDataDir, "outside_data_dir"),
        (CleanupSkipReason::NotAFolder, "not_a_folder"),
        (
            CleanupSkipReason::UnknownContainerState,
            "unknown_container_state",
        ),
        (CleanupSkipReason::InUse, "in_use"),
        (CleanupSkipReason::EngineUnavailable, "podman_unavailable"),
        (
            CleanupSkipReason::SharedWithLiveAgent,
            "shared_with_live_agent",
        ),
        (CleanupSkipReason::NoProjectRepo, "no_project_repo"),
        (CleanupSkipReason::ProjectRepo, "project_repo"),
        (
            CleanupSkipReason::SharedOutsideDataDir,
            "shared_outside_data_dir",
        ),
        (CleanupSkipReason::NotAGitWorktree, "not_a_git_worktree"),
        (CleanupSkipReason::Dirty, "dirty"),
        (CleanupSkipReason::RemoveFailed, "remove_failed"),
    ] {
        let mut listing = display_listing();
        listing.skipped.push(SkippedLeftover {
            item: listing.leftovers[0].clone(),
            reason,
        });
        assert!(
            format_leftovers(&listing, "C")[3]
                == format!(
                    "  a ({}): state folder {} (33 B): {expected}",
                    id('a'),
                    Rig::state_path('a', "runtime").display()
                ),
            "closed reason spelling"
        );
    }
}

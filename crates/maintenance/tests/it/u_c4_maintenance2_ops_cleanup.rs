use super::cleanup_rig::{
    Rig, display_listing, fixture_error, id, outside_link, state_item, string,
};
use std::path::Path;
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_maintenance::ops_cleanup::*;

impl wefton_execution_ports::isolation_backend::IsolationBackend for Rig {
    fn engine_command(
        &self,
        _argv: &[String],
        _timeout: std::time::Duration,
    ) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> {
        self.0.lock().unwrap().engine_calls += 1;
        Err(fixture_error())
    }
    fn probe(
        &self,
        _request: &wefton_contracts::platform_records::BackendProbeRequest,
    ) -> Result<wefton_contracts::platform_records::BackendProbeResult, WeftonError> {
        self.0.lock().unwrap().engine_calls += 1;
        Err(fixture_error())
    }
    fn spawn(
        &self,
        _request: &wefton_contracts::platform_records::BackendSpawnRequest,
    ) -> wefton_contracts::platform_records::BackendLaunchResult {
        self.0.lock().unwrap().engine_calls += 1;
        panic!("unexpected fixture capability")
    }
    fn network_apply(
        &self,
        _request: &wefton_contracts::platform_records::NetworkApplyRequest,
    ) -> Result<wefton_execution_ports::isolation_backend::NetworkApplyResult, WeftonError> {
        self.0.lock().unwrap().engine_calls += 1;
        Err(fixture_error())
    }
    fn exec_bounded(
        &self,
        _request: &wefton_contracts::platform_records::BoundedExecRequest,
    ) -> Result<wefton_execution_ports::isolation_backend::BoundedExecResult, WeftonError> {
        self.0.lock().unwrap().engine_calls += 1;
        Err(fixture_error())
    }
}

#[test]
fn f4_leftover_kinds_default_order() {
    assert_eq!(
        leftover_kinds(),
        vec![
            LeftoverKind::State,
            LeftoverKind::Volume,
            LeftoverKind::Worktree,
            LeftoverKind::Container
        ]
    );
}

#[test]
fn f4_size_text_none_is_not_measured() {
    assert!(
        size_text(None) == "size not measured",
        "absent measurement text"
    );
}

#[test]
fn f4_size_text_plain_bytes() {
    assert!(size_text(Some(33)) == "33 B", "byte text");
}

#[test]
fn f4_size_text_kilobytes() {
    assert!(
        size_text(Some(1536)) == "1.5 KB",
        "one decimal from KB upward"
    );
}

#[test]
fn f4_format_state_line_with_bytes() {
    let lines = format_leftovers(&display_listing(), "C");
    assert!(
        lines[1]
            == format!(
                "  a ({}): state folder {} (33 B)",
                id('a'),
                Rig::state_path('a', "runtime").display()
            ),
        "exact state line"
    );
}

#[test]
fn f4_format_ends_with_apply_command() {
    let lines = format_leftovers(&display_listing(), "C");
    assert!(
        lines[lines.len() - 2] == "Nothing was deleted. To delete these, run:",
        "apply introduction"
    );
    assert!(lines.last().unwrap() == "  C", "last line is exact command");
}

#[test]
fn f4_format_no_command_when_nothing_deletable() {
    let mut listing = display_listing();
    listing.skipped.push(SkippedLeftover {
        item: listing.leftovers.remove(0),
        reason: CleanupSkipReason::InUse,
    });
    listing.totals = LeftoverTotals { count: 0, bytes: 0 };
    let lines = format_leftovers(&listing, "C");
    let expected = vec![
        "Leftovers in data:".to_string(),
        "Skipped (never deleted):".to_string(),
        format!(
            "  a ({}): state folder {} (33 B): in_use",
            id('a'),
            Rig::state_path('a', "runtime").display()
        ),
        "Total: 0 item(s), 0 B in state folders.".to_string(),
    ];
    assert!(
        lines == expected,
        "skipped-only listing has no apply command"
    );
}

#[test]
fn f4_format_skipped_block_with_reason() {
    let mut listing = display_listing();
    let mut volume = state_item('a', "runtime", 33);
    volume.kind = LeftoverKind::Volume;
    volume.name = Some("volume-a".into());
    volume.bytes = None;
    listing.skipped.push(SkippedLeftover {
        item: volume,
        reason: CleanupSkipReason::InUse,
    });
    let lines = format_leftovers(&listing, "C");
    assert!(lines[2] == "Skipped (never deleted):", "skipped heading");
    assert!(
        lines[3]
            == format!(
                "  a ({}): state volume volume-a (size not measured): in_use",
                id('a')
            ),
        "volume skip text"
    );
}

#[test]
fn f4_format_nothing_to_list() {
    let mut listing = display_listing();
    listing.leftovers.clear();
    listing.totals = LeftoverTotals { count: 0, bytes: 0 };
    assert!(
        format_leftovers(&listing, "C") == vec!["No leftovers of retired agents in data."],
        "empty listing text"
    );
}

#[test]
fn f4_list_state_bytes_are_file_sizes() {
    let listing = Rig::fixture().list(vec![LeftoverKind::State]);
    assert_eq!(listing.leftovers, vec![state_item('a', "runtime", 33)]);
    assert_eq!(
        listing.totals,
        LeftoverTotals {
            count: 1,
            bytes: 33
        }
    );
    assert_eq!(
        listing.agents,
        vec![RetiredAgentLabel {
            agent_id: id('a'),
            agent_name: Some("a".into()),
            project_id: Some("p".into()),
            runtime: Some("runtime".into()),
            retired_at: Some("2026-01-02T00:00:00.000Z".into())
        }]
    );
}

#[test]
fn f4_list_stray_folder_not_owned() {
    let rig = Rig::fixture();
    rig.0
        .lock()
        .unwrap()
        .records
        .get_mut("agents")
        .unwrap()
        .retain(|a| a.id != id('a'));
    let listing = rig.list(vec![LeftoverKind::State]);
    let mut item = state_item('a', "runtime", 33);
    item.agent_name = None;
    item.project_id = None;
    item.bytes = None;
    assert_eq!(listing.leftovers, vec![]);
    assert_eq!(
        listing.skipped,
        vec![SkippedLeftover {
            item,
            reason: CleanupSkipReason::NotOwnedByRetiredAgent
        }]
    );
}

#[test]
fn f4_list_changes_nothing() {
    let rig = Rig::fixture();
    let before = rig.0.lock().unwrap().files.clone();
    let listing = rig.list(vec![LeftoverKind::State]);
    assert_eq!(listing.leftovers, vec![state_item('a', "runtime", 33)]);
    let m = rig.0.lock().unwrap();
    assert_eq!(m.writes, 0);
    assert!(m.events.is_empty(), "no audit appends");
    assert_eq!(m.engine_calls, 0);
    assert_eq!(m.calls, vec![]);
    assert_eq!(m.files, before);
    assert_eq!(m.log, Vec::<String>::new());
}

#[test]
fn f4_list_unknown_project_not_found() {
    let rig = Rig::fixture();
    let mut query = rig.query(vec![LeftoverKind::State]);
    query.project_id = Some("missing".into());
    let error = list_retired_leftovers(&rig, &rig, None, &query).unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert!(
        error.details.get("reason") == Some(&string("project_not_found")),
        "unknown project reason"
    );
}

#[test]
fn f4_list_without_engine_skips_volumes() {
    let rig = Rig::fixture();
    let listing = rig.list(leftover_kinds());
    assert_eq!(
        listing
            .leftovers
            .iter()
            .map(|i| i.kind.clone())
            .collect::<Vec<_>>(),
        vec![LeftoverKind::State]
    );
    assert!(!listing.volumes_checked);
    assert_eq!(rig.0.lock().unwrap().engine_calls, 0);
}

#[test]
fn f4_list_state_link_outside_data_dir() {
    let rig = Rig::fixture();
    outside_link(&rig);
    let listing = rig.list(vec![LeftoverKind::State]);
    let mut item = state_item('a', "runtime", 33);
    item.bytes = None;
    assert_eq!(listing.leftovers, vec![]);
    assert_eq!(
        listing.skipped,
        vec![SkippedLeftover {
            item,
            reason: CleanupSkipReason::OutsideDataDir
        }]
    );
}

#[test]
fn f4_list_engine_failure_unknown_container_state() {
    let rig = Rig::fixture();
    rig.worktrees();
    let listing = list_retired_leftovers(
        &rig,
        &rig,
        Some(&rig),
        &rig.query(vec![LeftoverKind::State, LeftoverKind::Worktree]),
    )
    .unwrap();
    assert_eq!(listing.leftovers, vec![]);
    assert_eq!(
        listing
            .skipped
            .iter()
            .map(|s| (
                s.item.kind.clone(),
                s.item.agent_id.clone(),
                s.reason.clone()
            ))
            .collect::<Vec<_>>(),
        vec![
            (
                LeftoverKind::State,
                Some(id('a')),
                CleanupSkipReason::UnknownContainerState
            ),
            (
                LeftoverKind::Worktree,
                Some(id('a')),
                CleanupSkipReason::UnknownContainerState
            ),
            (
                LeftoverKind::Worktree,
                Some(id('b')),
                CleanupSkipReason::UnknownContainerState
            ),
            (
                LeftoverKind::Worktree,
                Some(id('c')),
                CleanupSkipReason::UnknownContainerState
            ),
        ]
    );
    assert!(!listing.volumes_checked);
    let m = rig.0.lock().unwrap();
    assert!(m.directories.contains(&Rig::state_path('a', "runtime")));
    assert!(
        m.directories
            .contains(&Path::new("data").join("worktrees").join("a"))
    );
    assert_eq!(m.engine_calls, 0);
}

#[test]
fn f4_list_worktree_shared_with_live_agent() {
    let rig = Rig::fixture();
    rig.worktrees();
    rig.0.lock().unwrap().records.get_mut("agents").unwrap()[2]
        .fields
        .insert("status".into(), string("IDLE"));
    let listing = rig.list(vec![LeftoverKind::Worktree]);
    assert_eq!(
        listing
            .leftovers
            .iter()
            .map(|i| i.agent_id.clone())
            .collect::<Vec<_>>(),
        vec![Some(id('a'))]
    );
    assert_eq!(
        listing
            .skipped
            .iter()
            .map(|s| (s.item.agent_id.clone(), s.reason.clone()))
            .collect::<Vec<_>>(),
        vec![(Some(id('b')), CleanupSkipReason::SharedWithLiveAgent)]
    );
}

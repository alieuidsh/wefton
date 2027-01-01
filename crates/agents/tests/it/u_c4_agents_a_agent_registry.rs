use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_agents::agent_registry::{
    AgentBrief, AgentListFilter, AgentListRow, AgentRecord, AgentRef, AgentStatus, CurrentTurn,
    ModelSelection, ModelSelectionSource,
};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_policy_rules::rbac::AgentRole;
use wefton_state_ports::store::StoredRecord;

#[path = "agent_registry/fakes.rs"]
mod agent_registry_fakes;

use agent_registry_fakes::{
    FakeClock, FakePorts, MessageSeed, base_agent, carol_fixture, encode_agent, fmt_iso,
    matching_audit_fixture, put_agent, put_message, put_project, put_session, reason_of,
    refs_fixture, registry_of, scoped_audit_fixture, string_field, sys_secs,
};

#[test]
fn a_list_agent_registry_resolve_name() {
    let ports = Arc::new(FakePorts::new());
    let carol = carol_fixture(&ports, None);
    let registry = registry_of(ports);
    assert_eq!(
        wefton_agents::agent_registry::resolve_agent_id(&registry, "carol", None)
            .expect("name resolves"),
        carol.id
    );
    assert_eq!(
        wefton_agents::agent_registry::resolve_agent_id(&registry, "CAROL", Some("proj-a"))
            .expect("case-insensitive"),
        carol.id
    );
    assert_eq!(
        wefton_agents::agent_registry::resolve_agent_id(&registry, &carol.id, None)
            .expect("id resolves"),
        carol.id
    );
    assert_eq!(
        wefton_agents::agent_registry::resolve_agent_id(&registry, "nobody", None)
            .expect("unknown unchanged"),
        "nobody".to_string()
    );
}

#[test]
fn a_list_agent_registry_ambiguous_name() {
    let ports = Arc::new(FakePorts::new());
    put_project(&ports, "proj-a", "alpha");
    put_project(&ports, "proj-b", "beta");
    let mut first = base_agent(
        "agent_000000000000000000000000000011",
        "proj-a",
        1_700_000_011,
    );
    first.name = Some("dup".to_string());
    let mut second = base_agent(
        "agent_000000000000000000000000000022",
        "proj-b",
        1_700_000_012,
    );
    second.name = Some("dup".to_string());
    put_agent(&ports, &first);
    put_agent(&ports, &second);
    let registry = registry_of(ports);
    let error = wefton_agents::agent_registry::resolve_agent_id(&registry, "dup", None)
        .expect_err("ambiguous fails");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(reason_of(&error), Some("name_ambiguous".to_string()));
    assert!(
        error.message.contains("more than one project"),
        "message was {}",
        error.message
    );
    assert_eq!(
        wefton_agents::agent_registry::resolve_agent_id(&registry, "dup", Some("proj-a"))
            .expect("scoped a"),
        first.id
    );
    assert_eq!(
        wefton_agents::agent_registry::resolve_agent_id(&registry, "dup", Some("proj-b"))
            .expect("scoped b"),
        second.id
    );
}

#[test]
fn a_list_agent_registry_unknown_name() {
    let ports = Arc::new(FakePorts::new());
    let carol = carol_fixture(&ports, None);
    let registry = registry_of(ports);
    assert_eq!(
        wefton_agents::agent_registry::resolve_agent_id(&registry, "nobody", None)
            .expect("unknown unchanged"),
        "nobody".to_string()
    );
    let found =
        wefton_agents::agent_registry::get_agent(&registry, &carol.id).expect("known agent found");
    assert_eq!(found.id, carol.id);
    let error = wefton_agents::agent_registry::get_agent(&registry, "nobody")
        .expect_err("unknown not found");
    assert_eq!(error.code, ErrorCode::NotFound);
}

#[test]
fn resolve_edge_cases() {
    let ports = Arc::new(FakePorts::new());
    let carol = carol_fixture(&ports, None);
    let registry = registry_of(ports);
    assert_eq!(
        wefton_agents::agent_registry::resolve_agent_id(&registry, "", None)
            .expect("empty unchanged"),
        ""
    );
    assert_eq!(
        wefton_agents::agent_registry::resolve_agent_id(&registry, "   ", None)
            .expect("blank unchanged"),
        "   ".to_string()
    );
    assert_eq!(
        wefton_agents::agent_registry::resolve_agent_id(&registry, "c\u{e4}rol", None)
            .expect("non-ascii unchanged"),
        "c\u{e4}rol".to_string()
    );
    assert_eq!(
        wefton_agents::agent_registry::resolve_agent_id(&registry, "carol", Some("proj-unknown"))
            .expect("unknown project unchanged"),
        "carol".to_string()
    );
    assert_eq!(
        wefton_agents::agent_registry::resolve_agent_id(&registry, "carol", Some("proj-a"))
            .expect("scoped known"),
        carol.id
    );
    let empty_ports = Arc::new(FakePorts::new());
    let empty = registry_of(empty_ports);
    assert_eq!(
        wefton_agents::agent_registry::resolve_agent_id(&empty, "nobody", None)
            .expect("empty store unchanged"),
        "nobody".to_string()
    );
    let bare_ports = Arc::new(FakePorts::new());
    let mut first = base_agent(
        "agent_000000000000000000000000000031",
        "proj-a",
        1_700_000_031,
    );
    first.name = Some("shared".to_string());
    let mut second = base_agent(
        "agent_000000000000000000000000000032",
        "proj-b",
        1_700_000_032,
    );
    second.name = Some("shared".to_string());
    bare_ports.store.seed("agents", encode_agent(&first));
    bare_ports.store.seed("agents", encode_agent(&second));
    let bare = registry_of(bare_ports);
    let error = wefton_agents::agent_registry::resolve_agent_id(&bare, "shared", None)
        .expect_err("ambiguous fails");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(reason_of(&error), Some("name_ambiguous".to_string()));
    assert!(
        error.message.contains("(unknown project)"),
        "message was {}",
        error.message
    );
}

#[test]
fn get_agent_busy_turn_gating() {
    let ports = Arc::new(FakePorts::new());
    put_project(&ports, "proj-a", "alpha");
    let mut busy = base_agent(
        "agent_000000000000000000000000000041",
        "proj-a",
        1_700_000_041,
    );
    busy.status = AgentStatus::Busy;
    busy.current_turn = Some(CurrentTurn {
        turn_id: "turn-1".to_string(),
        session_id: "session-1".to_string(),
        message_id: "msg-1".to_string(),
        started_at: sys_secs(1_700_000_042),
        last_event_at: None,
        write: true,
        run_id: None,
        owner_epoch: None,
    });
    let mut idle = base_agent(
        "agent_000000000000000000000000000042",
        "proj-a",
        1_700_000_043,
    );
    idle.current_turn = Some(CurrentTurn {
        turn_id: "turn-stale".to_string(),
        session_id: "session-stale".to_string(),
        message_id: "msg-stale".to_string(),
        started_at: sys_secs(1_700_000_044),
        last_event_at: Some(sys_secs(1_700_000_045)),
        write: false,
        run_id: Some("run-9".to_string()),
        owner_epoch: None,
    });
    put_agent(&ports, &busy);
    put_agent(&ports, &idle);
    let registry = registry_of(ports);
    let seen = wefton_agents::agent_registry::get_agent(&registry, &busy.id).expect("busy found");
    let turn = seen.current_turn.expect("busy shows turn");
    assert_eq!(turn.turn_id, "turn-1".to_string());
    assert_eq!(turn.last_event_at, None);
    assert!(
        turn == busy.current_turn.expect("stored busy turn"),
        "stored busy turn preserved"
    );
    let quiet = wefton_agents::agent_registry::get_agent(&registry, &idle.id).expect("idle found");
    assert_eq!(quiet.current_turn, None);
    assert_eq!(fmt_iso(sys_secs(0)), "1970-01-01T00:00:00.000Z".to_string());
    let missing =
        wefton_agents::agent_registry::get_agent(&registry, "nobody").expect_err("unknown missing");
    assert_eq!(missing.code, ErrorCode::NotFound);
    let blank = wefton_agents::agent_registry::get_agent(&registry, "").expect_err("empty missing");
    assert_eq!(blank.code, ErrorCode::NotFound);
    let non_ascii = wefton_agents::agent_registry::get_agent(&registry, "c\u{e4}rol")
        .expect_err("non-ascii missing");
    assert_eq!(non_ascii.code, ErrorCode::NotFound);
    let spaced =
        wefton_agents::agent_registry::get_agent(&registry, "  ").expect_err("blank missing");
    assert_eq!(spaced.code, ErrorCode::NotFound);
    let empty_ports = Arc::new(FakePorts::new());
    let empty = registry_of(empty_ports);
    let gone =
        wefton_agents::agent_registry::get_agent(&empty, "agent_000000000000000000000000000041")
            .expect_err("empty store missing");
    assert_eq!(gone.code, ErrorCode::NotFound);
}

#[test]
fn list_agents_sorted_and_missing() {
    let ports = Arc::new(FakePorts::new());
    put_project(&ports, "proj-a", "alpha");
    put_project(&ports, "proj-empty", "empty");
    let later = base_agent(
        "agent_000000000000000000000000000052",
        "proj-a",
        1_700_000_060,
    );
    let earlier = base_agent(
        "agent_000000000000000000000000000051",
        "proj-a",
        1_700_000_050,
    );
    let mut same_time = base_agent(
        "agent_000000000000000000000000000050",
        "proj-a",
        1_700_000_050,
    );
    same_time.status = AgentStatus::Retired;
    put_agent(&ports, &later);
    put_agent(&ports, &earlier);
    put_agent(&ports, &same_time);
    let registry = registry_of(ports);
    let agents = wefton_agents::agent_registry::list_agents(&registry, "proj-a").expect("listed");
    assert_eq!(
        agents
            .iter()
            .map(|agent| agent.id.clone())
            .collect::<Vec<_>>(),
        vec![
            "agent_000000000000000000000000000050".to_string(),
            "agent_000000000000000000000000000051".to_string(),
            "agent_000000000000000000000000000052".to_string(),
        ]
    );
    assert_eq!(
        wefton_agents::agent_registry::list_agents(&registry, "proj-empty")
            .expect("empty ok")
            .len(),
        0
    );
    let missing = wefton_agents::agent_registry::list_agents(&registry, "proj-missing")
        .expect_err("missing project");
    assert_eq!(missing.code, ErrorCode::NotFound);
    assert!(
        missing.message == "project not found",
        "missing project message"
    );
    let blank =
        wefton_agents::agent_registry::list_agents(&registry, "").expect_err("blank project");
    assert_eq!(blank.code, ErrorCode::NotFound);
    let spaced =
        wefton_agents::agent_registry::list_agents(&registry, "  ").expect_err("spaced project");
    assert_eq!(spaced.code, ErrorCode::NotFound);
    let non_ascii = wefton_agents::agent_registry::list_agents(&registry, "c\u{e4}rol")
        .expect_err("non-ascii project");
    assert_eq!(non_ascii.code, ErrorCode::NotFound);
}

#[test]
fn registry_binds_state_ports() {
    let ports = Arc::new(FakePorts::new());
    let registry = registry_of(ports);
    assert_eq!(
        wefton_agents::agent_registry::resolve_agent_id(&registry, "nobody", None)
            .expect("bound registry resolves"),
        "nobody".to_string()
    );
}

#[cfg(target_os = "linux")]
#[test]
fn list_agent_rows_distinguishes_backslash_in_worktree_name() {
    let ports = Arc::new(FakePorts::new());
    put_project(&ports, "proj-a", "alpha");
    for (id, worktree) in [
        ("agent_000000000000000000000000000061", r"/work/a\b"),
        ("agent_000000000000000000000000000062", "/work/a/b"),
    ] {
        let mut agent = base_agent(id, "proj-a", 1_700_000_000);
        agent.worktree = Some(worktree.into());
        put_agent(&ports, &agent);
    }
    let registry = registry_of(ports);
    let rows = wefton_agents::agent_registry::list_agent_rows(
        &registry,
        &AgentListFilter {
            project_id: "proj-a".into(),
            status: None,
            role: None,
            all: false,
        },
    )
    .unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|row| row.shared_worktree_with.is_empty()));
    let reference = AgentRef {
        agent_id: rows[1].agent.id.clone(),
        alias: "peer".into(),
    };
    let updated = wefton_agents::agent_registry::set_agent_refs(
        &registry,
        "proj-a",
        "human:a",
        &rows[0].agent.id,
        std::slice::from_ref(&reference),
    )
    .expect("distinct worktrees can be referenced");
    assert_eq!(updated.refs, vec![reference]);
}

#[test]
fn list_agent_rows_filters_and_peers() {
    let ports = Arc::new(FakePorts::new());
    put_project(&ports, "proj-a", "alpha");
    let mut first = base_agent(
        "agent_000000000000000000000000000061",
        "proj-a",
        1_700_000_061,
    );
    first.name = Some("ann".to_string());
    first.worktree = Some("/work/shared".to_string());
    let mut second = base_agent(
        "agent_000000000000000000000000000062",
        "proj-a",
        1_700_000_062,
    );
    second.worktree = Some("/work/shared/".to_string());
    second.role = AgentRole::Reviewer;
    let mut hidden = base_agent(
        "agent_000000000000000000000000000063",
        "proj-a",
        1_700_000_063,
    );
    hidden.role = AgentRole::Reviewer;
    hidden.name = Some("auto-review-3".to_string());
    hidden.purpose = Some("one-shot review".to_string());
    let mut retired = base_agent(
        "agent_000000000000000000000000000064",
        "proj-a",
        1_700_000_064,
    );
    retired.status = AgentStatus::Retired;
    put_agent(&ports, &first);
    put_agent(&ports, &second);
    put_agent(&ports, &hidden);
    put_agent(&ports, &retired);
    let registry = registry_of(ports);
    let rows = wefton_agents::agent_registry::list_agent_rows(
        &registry,
        &AgentListFilter {
            project_id: "proj-a".to_string(),
            status: None,
            role: None,
            all: false,
        },
    )
    .expect("rows listed");
    assert_eq!(
        rows.iter()
            .map(|row| row.agent.id.clone())
            .collect::<Vec<_>>(),
        vec![
            "agent_000000000000000000000000000061".to_string(),
            "agent_000000000000000000000000000062".to_string(),
            "agent_000000000000000000000000000064".to_string(),
        ]
    );
    let first_row = &rows[0];
    assert_eq!(
        first_row.shared_worktree_with,
        vec!["agent_000000000000000000000000000062".to_string()]
    );
    assert_eq!(
        first_row.warning_reason,
        Some("shared_worktree".to_string())
    );
    let warning = first_row.warning.clone().expect("shared warning set");
    assert!(
        warning.contains("agent_000000000000000000000000000062"),
        "warning was {warning}"
    );
    assert_eq!(first_row.project.id, "proj-a".to_string());
    assert_eq!(first_row.project.name, "alpha".to_string());
    assert_eq!(rows[1].shared_worktree_with, vec!["ann".to_string()]);
    assert_eq!(
        rows[2].active_session,
        wefton_agents::agent_registry::ActiveSession::No
    );
    let shown = wefton_agents::agent_registry::list_agent_rows(
        &registry,
        &AgentListFilter {
            project_id: "proj-a".to_string(),
            status: None,
            role: None,
            all: true,
        },
    )
    .expect("all listed");
    assert_eq!(shown.len(), 4);
    let idle_only = wefton_agents::agent_registry::list_agent_rows(
        &registry,
        &AgentListFilter {
            project_id: "proj-a".to_string(),
            status: Some(AgentStatus::Idle),
            role: None,
            all: true,
        },
    )
    .expect("idle filtered");
    assert!(
        idle_only
            .iter()
            .all(|row| row.agent.status == AgentStatus::Idle)
    );
    assert_eq!(idle_only.len(), 3);
    let reviewers = wefton_agents::agent_registry::list_agent_rows(
        &registry,
        &AgentListFilter {
            project_id: "proj-a".to_string(),
            status: None,
            role: Some(AgentRole::Reviewer),
            all: true,
        },
    )
    .expect("reviewers filtered");
    assert_eq!(reviewers.len(), 2);
    let missing = wefton_agents::agent_registry::list_agent_rows(
        &registry,
        &AgentListFilter {
            project_id: "proj-missing".to_string(),
            status: None,
            role: None,
            all: false,
        },
    )
    .expect_err("missing project fails");
    assert_eq!(missing.code, ErrorCode::NotFound);
    for bad_project in ["", "  ", "c\u{e4}rol"] {
        let bad = wefton_agents::agent_registry::list_agent_rows(
            &registry,
            &AgentListFilter {
                project_id: bad_project.to_string(),
                status: None,
                role: None,
                all: false,
            },
        )
        .expect_err("bad project fails");
        assert_eq!(bad.code, ErrorCode::NotFound);
    }
}

#[test]
fn inspect_agent_full() {
    let ports = Arc::new(FakePorts::new());
    put_project(&ports, "proj-a", "alpha");
    let mut parent = base_agent(
        "agent_000000000000000000000000000071",
        "proj-a",
        1_700_000_071,
    );
    parent.name = Some("parent".to_string());
    let mut child = base_agent(
        "agent_000000000000000000000000000072",
        "proj-a",
        1_700_000_072,
    );
    child.parent_agent_id = Some(parent.id.clone());
    let mut worker = base_agent(
        "agent_000000000000000000000000000073",
        "proj-a",
        1_700_000_073,
    );
    worker.name = Some("worker".to_string());
    worker.parent_agent_id = Some(parent.id.clone());
    worker.status = AgentStatus::Busy;
    worker.worktree = Some("/work/w".to_string());
    worker.current_turn = Some(CurrentTurn {
        turn_id: "turn-7".to_string(),
        session_id: "session-7".to_string(),
        message_id: "msg-7".to_string(),
        started_at: sys_secs(1_700_000_074),
        last_event_at: Some(sys_secs(1_700_000_075)),
        write: true,
        run_id: Some("run-7".to_string()),
        owner_epoch: None,
    });
    put_agent(&ports, &parent);
    put_agent(&ports, &child);
    put_agent(&ports, &worker);
    put_message(
        &ports,
        &MessageSeed {
            id: "msg-01",
            project: "proj-a",
            from: "agent_000000000000000000000000000072",
            to: "agent_000000000000000000000000000073",
            kind: "QUESTION",
            state: "QUEUED",
            seq: 1,
            queued_at: None,
        },
    );
    put_message(
        &ports,
        &MessageSeed {
            id: "msg-02",
            project: "proj-a",
            from: "agent_000000000000000000000000000073",
            to: "agent_000000000000000000000000000072",
            kind: "ANSWER",
            state: "ACKNOWLEDGED",
            seq: 2,
            queued_at: None,
        },
    );
    put_message(
        &ports,
        &MessageSeed {
            id: "msg-03",
            project: "proj-a",
            from: "agent_000000000000000000000000000071",
            to: "agent_000000000000000000000000000073",
            kind: "BLOCKER",
            state: "ROUTED",
            seq: 3,
            queued_at: Some("2023-11-14T22:13:20.123Z"),
        },
    );
    put_session(
        &ports,
        "agent_000000000000000000000000000073",
        "test-transport",
        "write",
    );
    let registry = registry_of(ports);
    let inspection = wefton_agents::agent_registry::inspect_agent(
        &registry,
        "agent_000000000000000000000000000073",
        2,
    )
    .expect("inspected");
    assert_eq!(
        inspection.agent.id,
        "agent_000000000000000000000000000073".to_string()
    );
    assert_eq!(inspection.worktree, Some("/work/w".to_string()));
    assert_eq!(
        inspection.parent,
        Some(AgentBrief {
            id: parent.id.clone(),
            name: Some("parent".to_string()),
            role: AgentRole::Worker,
            status: AgentStatus::Idle,
        })
    );
    assert_eq!(inspection.children.len(), 0);
    assert!(inspection.recent_messages.len() == 2, "two recent messages");
    assert!(
        inspection.recent_messages[0].id == "msg-02",
        "first message id"
    );
    assert!(
        inspection.recent_messages[1].id == "msg-03",
        "second message id"
    );
    assert!(
        inspection.recent_messages[1].direction
            == wefton_agents::agent_registry::MessageDirection::In,
        "second message direction"
    );
    assert!(
        inspection.recent_messages[0].direction
            == wefton_agents::agent_registry::MessageDirection::Out,
        "first message direction"
    );
    assert_eq!(inspection.inbox_open, 2);
    assert_eq!(inspection.recent_audit.len(), 0);
    assert_eq!(inspection.held, None);
    assert_eq!(inspection.last_failure, None);
    let session = inspection.runtime_session.expect("session shown");
    assert_eq!(session.transport, Some("test-transport".to_string()));
    assert_eq!(
        session.write_access,
        Some(wefton_execution_ports::transport::RuntimeWriteAccess::Write)
    );
    let turn = inspection.current_turn.expect("busy turn shown");
    assert_eq!(turn.last_event_at, Some(sys_secs(1_700_000_075)));
    let parent_view = wefton_agents::agent_registry::inspect_agent(&registry, &parent.id, 10)
        .expect("parent inspected");
    assert_eq!(parent_view.parent, None);
    assert_eq!(parent_view.children.len(), 2);
    assert_eq!(parent_view.current_turn, None);
}

#[test]
fn inspect_agent_unknown_and_limits() {
    let ports = Arc::new(FakePorts::new());
    put_project(&ports, "proj-a", "alpha");
    let carol = carol_fixture(&ports, None);
    for (id, seq) in [("old", 1), ("new", 2)] {
        put_message(
            &ports,
            &MessageSeed {
                id,
                project: "proj-a",
                from: "sender",
                to: &carol.id,
                kind: "INFO",
                state: "QUEUED",
                seq,
                queued_at: None,
            },
        );
    }
    let registry = registry_of(ports);
    for unknown in ["nobody", "", "  ", "c\u{e4}rol"] {
        let error = wefton_agents::agent_registry::inspect_agent(&registry, unknown, 10)
            .expect_err("unknown fails");
        assert_eq!(error.code, ErrorCode::NotFound);
    }
    let bare_ports = Arc::new(FakePorts::new());
    put_project(&bare_ports, "proj-a", "alpha");
    let bare = registry_of(bare_ports);
    let gone = wefton_agents::agent_registry::inspect_agent(&bare, &carol.id, 10)
        .expect_err("empty store fails");
    assert_eq!(gone.code, ErrorCode::NotFound);
    let full = wefton_agents::agent_registry::inspect_agent(&registry, &carol.id, 100)
        .expect("limit 100 ok");
    assert!(
        full.recent_messages.len() == 2,
        "full message list has both rows"
    );
    let one =
        wefton_agents::agent_registry::inspect_agent(&registry, &carol.id, 1).expect("limit 1 ok");
    assert!(one.recent_messages.len() == 1, "one newest message");
    assert!(
        one.recent_messages[0].id == "new",
        "newest message retained"
    );
    for bad in [0, 101] {
        let error = wefton_agents::agent_registry::inspect_agent(&registry, &carol.id, bad)
            .expect_err("bad limit fails");
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert!(
            error.message == "limit must be an integer in [1, 100]",
            "invalid limit message"
        );
    }
}

#[test]
fn get_agent_refs_views() {
    let ports = Arc::new(FakePorts::new());
    put_project(&ports, "proj-a", "alpha");
    let mut holder = base_agent(
        "agent_000000000000000000000000000081",
        "proj-a",
        1_700_000_081,
    );
    holder.name = Some("holder".to_string());
    holder.worktree = Some("/work/holder".to_string());
    holder.refs = vec![AgentRef {
        agent_id: "agent_000000000000000000000000000082".to_string(),
        alias: "doc".to_string(),
    }];
    holder.refs.push(AgentRef {
        agent_id: "agent_000000000000000000000000000099".to_string(),
        alias: "gone".to_string(),
    });
    let mut target = base_agent(
        "agent_000000000000000000000000000082",
        "proj-a",
        1_700_000_082,
    );
    target.name = Some("target".to_string());
    target.worktree = Some("/work/target".to_string());
    put_agent(&ports, &holder);
    put_agent(&ports, &target);
    let registry = registry_of(ports);
    let views =
        wefton_agents::agent_registry::get_agent_refs(&registry, &holder.id).expect("refs shown");
    assert_eq!(views.len(), 2);
    assert_eq!(views[0].name, Some("target".to_string()));
    assert_eq!(views[0].worktree, Some("/work/target".to_string()));
    assert_eq!(views[0].status, Some(AgentStatus::Idle));
    assert_eq!(views[1].name, None);
    assert_eq!(views[1].worktree, None);
    assert_eq!(views[1].status, None);
    let missing = wefton_agents::agent_registry::get_agent_refs(&registry, "nobody")
        .expect_err("unknown fails");
    assert_eq!(missing.code, ErrorCode::NotFound);
    let blank =
        wefton_agents::agent_registry::get_agent_refs(&registry, "").expect_err("empty fails");
    assert_eq!(blank.code, ErrorCode::NotFound);
    let spaced =
        wefton_agents::agent_registry::get_agent_refs(&registry, "  ").expect_err("spaced fails");
    assert_eq!(spaced.code, ErrorCode::NotFound);
    let non_ascii = wefton_agents::agent_registry::get_agent_refs(&registry, "c\u{e4}rol")
        .expect_err("non-ascii fails");
    assert_eq!(non_ascii.code, ErrorCode::NotFound);
    let empty_ports = Arc::new(FakePorts::new());
    let empty = registry_of(empty_ports);
    let gone = wefton_agents::agent_registry::get_agent_refs(
        &empty,
        "agent_000000000000000000000000000081",
    )
    .expect_err("empty store fails");
    assert_eq!(gone.code, ErrorCode::NotFound);
}

#[test]
fn set_agent_refs_ok_and_clear() {
    let ports = Arc::new(FakePorts::new());
    let (holder, targets) = refs_fixture(&ports);
    let registry = registry_of(ports);
    let updated = wefton_agents::agent_registry::set_agent_refs(
        &registry,
        "proj-a",
        "human:a",
        &holder,
        &[AgentRef {
            agent_id: targets[0].clone(),
            alias: "Doc".to_string(),
        }],
    )
    .expect("refs set");
    assert_eq!(
        updated.refs,
        vec![AgentRef {
            agent_id: targets[0].clone(),
            alias: "Doc".to_string()
        }]
    );
    let cleared =
        wefton_agents::agent_registry::set_agent_refs(&registry, "proj-a", "human:a", &holder, &[])
            .expect("refs cleared");
    assert_eq!(cleared.refs.len(), 0);
    let views =
        wefton_agents::agent_registry::get_agent_refs(&registry, &holder).expect("refs shown");
    assert_eq!(views.len(), 0);
}

#[test]
fn set_agent_refs_model_claim_sets_no_refs() {
    let ports = Arc::new(FakePorts::new());
    let (holder, targets) = refs_fixture(&ports);
    let registry = registry_of(ports);
    let error = wefton_agents::agent_registry::set_agent_refs(
        &registry,
        "proj-a",
        "model:atlas",
        &holder,
        &[AgentRef {
            agent_id: targets[0].clone(),
            alias: "Doc".to_string(),
        }],
    )
    .unwrap_err();
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::Forbidden
    );
}

#[test]
#[rustfmt::skip]
fn set_agent_refs_rejects_authority_lock_after_project_lock() {
    let ports = Arc::new(FakePorts::new());
    let (holder, targets) = refs_fixture(&ports);
    let registry = registry_of(ports);
    let project = wefton_state_ports::store::authority_reentry::enter_project();
    let refs = [AgentRef { agent_id: targets[0].clone(), alias: "Doc".into() }];
    let error = wefton_agents::agent_registry::set_agent_refs(&registry, "proj-a", "human:a", &holder, &refs).unwrap_err();
    assert_eq!(error.details.get("reason"), Some(&JsonValue::String("lock_order_violation".into())));
    drop(project);
}

#[test]
fn set_agent_refs_limit() {
    let ports = Arc::new(FakePorts::new());
    let (holder, targets) = refs_fixture(&ports);
    let registry = registry_of(ports);
    let eight: Vec<AgentRef> = targets[..8]
        .iter()
        .enumerate()
        .map(|(index, id)| AgentRef {
            agent_id: id.clone(),
            alias: format!("ref-{index}"),
        })
        .collect();
    let stored = wefton_agents::agent_registry::set_agent_refs(
        &registry, "proj-a", "human:a", &holder, &eight,
    )
    .expect("eight refs ok");
    assert_eq!(stored.refs.len(), 8);
    let nine: Vec<AgentRef> = targets
        .iter()
        .enumerate()
        .map(|(index, id)| AgentRef {
            agent_id: id.clone(),
            alias: format!("ref-{index}"),
        })
        .collect();
    let error = wefton_agents::agent_registry::set_agent_refs(
        &registry, "proj-a", "human:a", &holder, &nine,
    )
    .expect_err("nine refs fail");
    assert_eq!(error.code, ErrorCode::LimitExceeded);
    assert_eq!(reason_of(&error), Some("ref_limit_reached".to_string()));
    assert!(
        error.details.get("max") == Some(&JsonValue::Number(JsonNumber::Unsigned(8))),
        "ref limit detail max must be 8"
    );
}

#[test]
fn set_agent_refs_refusals() {
    let ports = Arc::new(FakePorts::new());
    let (holder, targets) = refs_fixture(&ports);
    let mut retired_target = base_agent(
        "agent_000000000000000000000000000110",
        "proj-a",
        1_700_000_110,
    );
    retired_target.status = AgentStatus::Retired;
    retired_target.worktree = Some("/work/old".to_string());
    let mut bare_target = base_agent(
        "agent_000000000000000000000000000111",
        "proj-a",
        1_700_000_111,
    );
    bare_target.worktree = None;
    let mut same_tree = base_agent(
        "agent_000000000000000000000000000112",
        "proj-a",
        1_700_000_112,
    );
    same_tree.worktree = Some("/work/holder/".to_string());
    put_agent(&ports, &retired_target);
    put_agent(&ports, &bare_target);
    put_agent(&ports, &same_tree);
    let registry = registry_of(ports);
    for bad in [
        "has space",
        "   ",
        "",
        ".",
        "..",
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    ] {
        let error = wefton_agents::agent_registry::set_agent_refs(
            &registry,
            "proj-a",
            "human:a",
            &holder,
            &[AgentRef {
                agent_id: targets[0].clone(),
                alias: bad.to_string(),
            }],
        )
        .expect_err("bad alias fails");
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(reason_of(&error), Some("ref_alias_invalid".to_string()));
    }
    let non_ascii = wefton_agents::agent_registry::set_agent_refs(
        &registry,
        "proj-a",
        "human:a",
        &holder,
        &[AgentRef {
            agent_id: targets[0].clone(),
            alias: "caf\u{e9}".to_string(),
        }],
    )
    .expect_err("non-ascii alias fails");
    assert_eq!(reason_of(&non_ascii), Some("ref_alias_invalid".to_string()));
    let dup_alias = wefton_agents::agent_registry::set_agent_refs(
        &registry,
        "proj-a",
        "human:a",
        &holder,
        &[
            AgentRef {
                agent_id: targets[0].clone(),
                alias: "Doc".to_string(),
            },
            AgentRef {
                agent_id: targets[1].clone(),
                alias: "doc".to_string(),
            },
        ],
    )
    .expect_err("duplicate alias fails");
    assert_eq!(dup_alias.code, ErrorCode::Conflict);
    assert_eq!(reason_of(&dup_alias), Some("ref_alias_in_use".to_string()));
    let dup_target = wefton_agents::agent_registry::set_agent_refs(
        &registry,
        "proj-a",
        "human:a",
        &holder,
        &[
            AgentRef {
                agent_id: targets[0].clone(),
                alias: "one".to_string(),
            },
            AgentRef {
                agent_id: targets[0].clone(),
                alias: "two".to_string(),
            },
        ],
    )
    .expect_err("duplicate target fails");
    assert_eq!(dup_target.code, ErrorCode::InvalidInput);
    assert_eq!(reason_of(&dup_target), Some("ref_duplicate".to_string()));
    let unknown = wefton_agents::agent_registry::set_agent_refs(
        &registry,
        "proj-a",
        "human:a",
        &holder,
        &[AgentRef {
            agent_id: "agent_000000000000000000000000009999".to_string(),
            alias: "doc".to_string(),
        }],
    )
    .expect_err("unknown target fails");
    assert_eq!(unknown.code, ErrorCode::NotFound);
    assert_eq!(
        reason_of(&unknown),
        Some("ref_target_not_found".to_string())
    );
    let retired = wefton_agents::agent_registry::set_agent_refs(
        &registry,
        "proj-a",
        "human:a",
        &holder,
        &[AgentRef {
            agent_id: retired_target.id.clone(),
            alias: "old".to_string(),
        }],
    )
    .expect_err("retired target fails");
    assert_eq!(reason_of(&retired), Some("ref_target_retired".to_string()));
    let bare = wefton_agents::agent_registry::set_agent_refs(
        &registry,
        "proj-a",
        "human:a",
        &holder,
        &[AgentRef {
            agent_id: bare_target.id.clone(),
            alias: "bare".to_string(),
        }],
    )
    .expect_err("bare target fails");
    assert_eq!(
        reason_of(&bare),
        Some("ref_target_has_no_worktree".to_string())
    );
    let selbst = wefton_agents::agent_registry::set_agent_refs(
        &registry,
        "proj-a",
        "human:a",
        &holder,
        &[AgentRef {
            agent_id: holder.clone(),
            alias: "me".to_string(),
        }],
    )
    .expect_err("self reference fails");
    assert_eq!(reason_of(&selbst), Some("ref_self".to_string()));
    let shared = wefton_agents::agent_registry::set_agent_refs(
        &registry,
        "proj-a",
        "human:a",
        &holder,
        &[AgentRef {
            agent_id: same_tree.id.clone(),
            alias: "twin".to_string(),
        }],
    )
    .expect_err("shared worktree self fails");
    assert_eq!(reason_of(&shared), Some("ref_self".to_string()));
    let peer = wefton_agents::agent_registry::set_agent_refs(
        &registry,
        "proj-a",
        "human:a",
        &holder,
        &[AgentRef {
            agent_id: targets[0].clone(),
            alias: "peer".to_string(),
        }],
    )
    .expect("peer ok");
    assert_eq!(peer.refs.len(), 1);
}

#[test]
fn set_agent_refs_state() {
    let ports = Arc::new(FakePorts::new());
    let (holder, targets) = refs_fixture(&ports);
    let mut retired = base_agent(
        "agent_000000000000000000000000000120",
        "proj-a",
        1_700_000_120,
    );
    retired.status = AgentStatus::Retired;
    put_agent(&ports, &retired);
    let mut elsewhere = base_agent(
        "agent_000000000000000000000000000121",
        "proj-b",
        1_700_000_121,
    );
    elsewhere.worktree = Some("/work/elsewhere".to_string());
    ports.store.seed("agents", encode_agent(&elsewhere));
    let registry = registry_of(ports);
    let missing_project = wefton_agents::agent_registry::set_agent_refs(
        &registry,
        "proj-missing",
        "human:a",
        &holder,
        &[AgentRef {
            agent_id: targets[0].clone(),
            alias: "doc".to_string(),
        }],
    )
    .expect_err("missing project fails");
    assert_eq!(missing_project.code, ErrorCode::NotFound);
    assert!(
        missing_project.message == "project not found",
        "missing project message"
    );
    let wrong_project = wefton_agents::agent_registry::set_agent_refs(
        &registry,
        "proj-a",
        "human:a",
        &elsewhere.id,
        &[AgentRef {
            agent_id: targets[0].clone(),
            alias: "doc".to_string(),
        }],
    )
    .expect_err("agent of another project fails");
    assert_eq!(wrong_project.code, ErrorCode::NotFound);
    assert!(
        wrong_project.message == "agent not found in project",
        "wrong project message"
    );
    let retired_call = wefton_agents::agent_registry::set_agent_refs(
        &registry,
        "proj-a",
        "human:a",
        &retired.id,
        &[],
    )
    .expect_err("retired agent fails");
    assert_eq!(retired_call.code, ErrorCode::InvalidTransition);
    assert_eq!(reason_of(&retired_call), Some("agent_retired".to_string()));
}

#[test]
fn roster_and_bindings_project() {
    use wefton_feature_ports::agents::AgentService;
    let ports = Arc::new(FakePorts::new());
    put_project(&ports, "proj-a", "alpha");
    let mut busy = base_agent(
        "agent_000000000000000000000000000131",
        "proj-a",
        1_700_000_131,
    );
    busy.role = AgentRole::Leader;
    busy.status = AgentStatus::Busy;
    busy.current_turn = Some(CurrentTurn {
        turn_id: "turn-3".to_string(),
        session_id: "session-3".to_string(),
        message_id: "msg-3".to_string(),
        started_at: sys_secs(1_700_000_132),
        last_event_at: None,
        write: false,
        run_id: None,
        owner_epoch: None,
    });
    let idle = base_agent(
        "agent_000000000000000000000000000132",
        "proj-a",
        1_700_000_133,
    );
    put_agent(&ports, &busy);
    put_agent(&ports, &idle);
    let registry = registry_of(ports);
    let service: &dyn AgentService = &registry;
    let roster = service.roster("proj-a").expect("roster ok");
    assert_eq!(roster.len(), 2);
    assert_eq!(
        roster[0].agent_id,
        Some("agent_000000000000000000000000000131".to_string())
    );
    assert_eq!(roster[0].runtime_or_route_id, "test.runtime".to_string());
    assert_eq!(roster[0].current_turn, Some("turn-3".to_string()));
    assert_eq!(
        roster[0].latest_admitted_turn_start,
        Some(sys_secs(1_700_000_132))
    );
    assert_eq!(roster[1].current_turn, None);
    let bindings = service.bindings("proj-a").expect("bindings ok");
    assert_eq!(bindings.len(), 2);
    let missing = service
        .roster("proj-missing")
        .expect_err("missing project fails");
    assert_eq!(missing.code, ErrorCode::NotFound);
    let missing_bindings = service.bindings("").expect_err("blank project fails");
    assert_eq!(missing_bindings.code, ErrorCode::NotFound);
}

#[test]
fn admitted_work_and_capabilities_empty() {
    use wefton_feature_ports::agents::AgentService;
    let ports = Arc::new(FakePorts::new());
    put_project(&ports, "proj-a", "alpha");
    let agent = base_agent(
        "agent_000000000000000000000000000141",
        "proj-a",
        1_700_000_141,
    );
    put_agent(&ports, &agent);
    let registry = registry_of(ports);
    let service: &dyn AgentService = &registry;
    assert_eq!(
        service.admitted_work("proj-a").expect("admitted ok").len(),
        0
    );
    assert_eq!(
        service
            .capabilities("test.runtime")
            .expect("capabilities ok")
            .len(),
        0
    );
    assert_eq!(service.capabilities("").expect("blank runtime ok").len(), 0);
    let missing = service
        .admitted_work("proj-missing")
        .expect_err("missing project fails");
    assert_eq!(missing.code, ErrorCode::NotFound);
}

#[test]
fn list_agent_row_types() {
    let row = AgentListRow {
        agent: base_agent(
            "agent_000000000000000000000000000151",
            "proj-a",
            1_700_000_151,
        ),
        shared_worktree_with: Vec::new(),
        warning_reason: None,
        warning: None,
        last_activity_at: None,
        active_session: wefton_agents::agent_registry::ActiveSession::Unknown,
        project: wefton_agents::agent_registry::ProjectRef {
            id: "proj-a".to_string(),
            name: "alpha".to_string(),
        },
    };
    assert_eq!(
        row.agent.id,
        "agent_000000000000000000000000000151".to_string()
    );
    let brief = AgentBrief {
        id: "agent_000000000000000000000000000151".to_string(),
        name: None,
        role: AgentRole::Worker,
        status: AgentStatus::Idle,
    };
    assert_eq!(brief.role, AgentRole::Worker);
}

#[test]
fn fake_store_delete_checks_expected_version() {
    use wefton_state_ports::store::StorePort;

    let ports = FakePorts::new();
    ports.store.seed(
        "agents",
        StoredRecord {
            id: "one".to_string(),
            version: 2,
            fields: BTreeMap::new(),
        },
    );
    let error = ports
        .store
        .delete("agents", "one", Some(1))
        .expect_err("stale version");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert!(
        error.message == "version conflict",
        "version conflict message"
    );
    assert!(ports.store.get("agents", "one").expect("read").is_some());
    assert!(
        ports
            .store
            .delete("agents", "one", Some(2))
            .expect("delete")
            .value
    );
    assert!(
        !ports
            .store
            .delete("agents", "one", None)
            .expect("missing")
            .value
    );
}

#[test]
fn current_leader_uses_injected_clock_at_expiry() {
    use std::sync::atomic::Ordering;
    use wefton_feature_ports::agents::AgentService;

    let ports = Arc::new(FakePorts::new());
    put_project(&ports, "project", "alpha");
    put_project(&ports, "missing", "empty");
    let clock = Arc::new(FakeClock::new(9));
    let registry = wefton_agents::agent_registry::agent_registry(ports.clone(), clock.clone());
    assert_eq!(
        registry.current_leader("missing").expect("missing lease"),
        None
    );
    let mut fields = BTreeMap::new();
    fields.insert(
        "leaderId".to_string(),
        JsonValue::String("leader".to_string()),
    );
    fields.insert(
        "epoch".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(1)),
    );
    fields.insert(
        "expiresAt".to_string(),
        JsonValue::String("1970-01-01T00:00:10.000Z".to_string()),
    );
    string_field(&mut fields, "actor", "agent:leader");
    string_field(&mut fields, "acquiredAt", "1970-01-01T00:00:00.000Z");
    ports.store.seed(
        "leases",
        StoredRecord {
            id: "project".to_string(),
            version: 1,
            fields,
        },
    );
    assert_eq!(
        registry.current_leader("project").expect("live"),
        Some("leader".to_string())
    );
    clock.seconds.store(10, Ordering::SeqCst);
    assert_eq!(registry.current_leader("project").expect("expired"), None);
    clock.seconds.store(11, Ordering::SeqCst);
    assert_eq!(
        registry.current_leader("project").expect("after expiry"),
        None
    );
    assert_eq!(clock.calls.load(Ordering::SeqCst), 4);
}

#[test]
fn service_resolves_agent_name() {
    use wefton_feature_ports::agents::AgentService;

    let ports = Arc::new(FakePorts::new());
    let carol = carol_fixture(&ports, None);
    let registry = registry_of(ports);
    assert_eq!(
        registry.resolve_agent_id("CAROL", None).expect("resolve"),
        carol.id
    );
}

#[test]
fn wait_agent_lock_fails_closed() {
    use wefton_feature_ports::agents::{AgentLockRequest, AgentService};

    let registry = registry_of(Arc::new(FakePorts::new()));
    let request = AgentLockRequest {
        project_id: "project".to_string(),
        agent_id: "agent".to_string(),
        kind: "retire".to_string(),
        pid: 1,
        heartbeat_ms: 1,
        stale_ms: 1,
    };
    let result = registry.wait_agent_lock(&request, Duration::ZERO);
    assert!(result.is_err());
    let error = result.err().expect("lock refused");
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(
        error.message == "service dependency unavailable",
        "service unavailable message"
    );
}

#[test]
fn set_refs_rejects_retired_actor() {
    use wefton_state_ports::store::StorePort;
    let ports = Arc::new(FakePorts::new());
    let (holder, targets) = refs_fixture(&ports);
    let mut actor = base_agent("retired-leader", "proj-a", 1_700_000_000);
    actor.role = AgentRole::Leader;
    actor.status = AgentStatus::Retired;
    put_agent(&ports, &actor);
    let before = ports
        .store
        .get("agents", &holder)
        .expect("read before")
        .expect("holder");
    let registry = registry_of(ports.clone());
    let error = wefton_agents::agent_registry::set_agent_refs(
        &registry,
        "proj-a",
        "agent:retired-leader",
        &holder,
        &[AgentRef {
            agent_id: targets[0].clone(),
            alias: "doc".to_string(),
        }],
    )
    .expect_err("retired actor refused");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(reason_of(&error), Some("agent_retired".to_string()));
    let after = ports
        .store
        .get("agents", &holder)
        .expect("read after")
        .expect("holder");
    assert_eq!(after.version, before.version);
    assert!(after.fields == before.fields, "record unchanged");
}

#[test]
fn current_leader_rejects_missing_project() {
    use std::sync::atomic::Ordering;
    use wefton_feature_ports::agents::AgentService;
    let ports = Arc::new(FakePorts::new());
    let clock = Arc::new(FakeClock::new(9));
    let registry = wefton_agents::agent_registry::agent_registry(ports.clone(), clock.clone());
    let error = registry
        .current_leader("absent")
        .expect_err("missing project");
    assert_eq!(error.code, ErrorCode::NotFound);
    let mut fields = BTreeMap::new();
    string_field(&mut fields, "leaderId", "leader");
    fields.insert(
        "expiresAt".to_string(),
        JsonValue::String("1970-01-01T00:00:10.000Z".to_string()),
    );
    string_field(&mut fields, "actor", "agent:leader");
    string_field(&mut fields, "acquiredAt", "1970-01-01T00:00:00.000Z");
    fields.insert(
        "epoch".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(1)),
    );
    ports.store.seed(
        "leases",
        StoredRecord {
            id: "absent".to_string(),
            version: 1,
            fields,
        },
    );
    let error = registry.current_leader("absent").expect_err("orphan lease");
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(clock.calls.load(Ordering::SeqCst), 0);
}

#[test]
fn list_and_inspect_use_matching_audit_activity() {
    let ports = matching_audit_fixture();
    let registry = registry_of(ports);
    let rows = wefton_agents::agent_registry::list_agent_rows(
        &registry,
        &AgentListFilter {
            project_id: "proj-a".to_string(),
            status: None,
            role: None,
            all: true,
        },
    )
    .expect("rows");
    assert_eq!(
        rows.iter()
            .find(|row| row.agent.id == "idle")
            .expect("idle")
            .last_activity_at,
        Some(sys_secs(20))
    );
    assert_eq!(
        rows.iter()
            .find(|row| row.agent.id == "busy")
            .expect("busy")
            .last_activity_at,
        Some(sys_secs(30))
    );
    let inspected =
        wefton_agents::agent_registry::inspect_agent(&registry, "idle", 10).expect("inspect");
    assert_eq!(inspected.recent_audit.len(), 1);
    assert_eq!(inspected.recent_audit[0].seq, 1);
    assert_eq!(inspected.recent_audit[0].ts, sys_secs(20));
    assert_eq!(inspected.recent_audit[0].action, "message.send");
    assert_eq!(inspected.recent_audit[0].actor, "agent:idle");
    assert!(
        inspected.recent_audit[0].scope == JsonValue::String("project:proj-a".to_string()),
        "audit project scope"
    );
}

#[test]
fn set_refs_refuses_invalid_and_foreign_actors() {
    use wefton_state_ports::store::StorePort;

    let ports = Arc::new(FakePorts::new());
    let (holder, targets) = refs_fixture(&ports);
    let mut leader = base_agent("leader", "proj-a", 1_700_000_001);
    leader.role = AgentRole::Leader;
    put_agent(&ports, &leader);
    let mut foreign = base_agent("foreign", "proj-b", 1_700_000_002);
    foreign.role = AgentRole::Leader;
    put_agent(&ports, &foreign);
    let before = ports
        .store
        .get("agents", &holder)
        .expect("read")
        .expect("holder");
    let registry = registry_of(ports.clone());
    let refs = [AgentRef {
        agent_id: targets[0].clone(),
        alias: "doc".to_string(),
    }];
    for actor in ["", "  ", "agent:unknown", "agent:foreign", "雪"] {
        let error = wefton_agents::agent_registry::set_agent_refs(
            &registry, "proj-a", actor, &holder, &refs,
        )
        .expect_err("invalid actor refused");
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert!(
            error.message == "actor is not authorized",
            "authorization message"
        );
        let after = ports
            .store
            .get("agents", &holder)
            .expect("read")
            .expect("holder");
        assert_eq!(after.version, before.version);
        assert!(
            after.fields == before.fields,
            "refusal leaves record unchanged"
        );
    }
    let accepted = wefton_agents::agent_registry::set_agent_refs(
        &registry,
        "proj-a",
        "agent:leader",
        &holder,
        &refs,
    )
    .expect("project leader allowed");
    assert_eq!(accepted.refs.len(), 1);
    assert_eq!(accepted.refs[0].agent_id, targets[0]);
    assert_eq!(accepted.refs[0].alias, "doc");
    let human = wefton_agents::agent_registry::set_agent_refs(
        &registry,
        "proj-a",
        "human:雪",
        &holder,
        &refs,
    )
    .expect("named human allowed");
    assert_eq!(human.refs.len(), 1);
    assert_eq!(human.refs[0].alias, "doc");
}

#[test]
fn agent_scoped_audit_is_projected() {
    let registry = registry_of(scoped_audit_fixture());
    let inspection =
        wefton_agents::agent_registry::inspect_agent(&registry, "idle", 10).expect("inspect");
    assert_eq!(inspection.recent_audit.len(), 1);
    assert_eq!(inspection.recent_audit[0].seq, 1);
    assert_eq!(inspection.recent_audit[0].ts, sys_secs(20));
    let rows = wefton_agents::agent_registry::list_agent_rows(
        &registry,
        &AgentListFilter {
            project_id: "proj-a".to_string(),
            status: None,
            role: None,
            all: true,
        },
    )
    .expect("list");
    assert_eq!(rows[0].last_activity_at, Some(sys_secs(20)));
}

#[test]
fn other_agent_scoped_audit_is_excluded() {
    let registry = registry_of(scoped_audit_fixture());
    let inspection =
        wefton_agents::agent_registry::inspect_agent(&registry, "idle", 10).expect("inspect");
    assert_eq!(inspection.recent_audit.len(), 1);
    assert_eq!(inspection.recent_audit[0].seq, 1);
    assert_ne!(inspection.recent_audit[0].seq, 2);
}

#[test]
fn freshnew_worktree_of_and_refs_follow_the_current_seat() {
    let ports = Arc::new(FakePorts::new());
    let project = "project_00000000000000000000000000000001";
    put_project(&ports, project, "alpha");
    let mut writer = base_agent(
        "agent_00000000000000000000000000000001",
        project,
        1_700_000_081,
    );
    writer.worktree = Some("/old".into());
    let mut reviewer = base_agent(
        "agent_00000000000000000000000000000002",
        project,
        1_700_000_082,
    );
    reviewer.role = AgentRole::Reviewer;
    reviewer.worktree_of = Some(writer.id.clone());
    reviewer.worktree = writer.worktree.clone();
    let mut holder = base_agent(
        "agent_00000000000000000000000000000003",
        project,
        1_700_000_083,
    );
    holder.refs = vec![AgentRef {
        agent_id: reviewer.id.clone(),
        alias: "reader".into(),
    }];
    put_agent(&ports, &writer);
    put_agent(&ports, &reviewer);
    put_agent(&ports, &holder);
    let registry = registry_of(ports.clone());
    for path in ["/old", "/new"] {
        writer.worktree = Some(path.into());
        put_agent(&ports, &writer);
        let seen = wefton_agents::agent_registry::get_agent(&registry, &reviewer.id).unwrap();
        assert_eq!(seen.worktree, writer.worktree);
        let refs = wefton_agents::agent_registry::get_agent_refs(&registry, &holder.id).unwrap();
        assert_eq!(refs[0].worktree, writer.worktree);
        let JsonValue::Object(row) =
            wefton_feature_ports::agents::AgentService::get_agent(&registry, &reviewer.id).unwrap()
        else {
            panic!()
        };
        assert_eq!(row["worktree"], JsonValue::String(path.into()));
    }
}

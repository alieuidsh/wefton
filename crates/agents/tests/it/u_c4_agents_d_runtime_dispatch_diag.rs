use std::time::{Duration, UNIX_EPOCH};

use wefton_agents::agent_dispatch::{RunRow, RunState};
use wefton_agents::agent_lock::AgentLockRecord;
use wefton_agents::agent_registry::{
    AgentRecord, AgentStatus, CurrentTurn, ModelSelection, ModelSelectionSource,
};
use wefton_agents::runtime_dispatch_diag::{
    ActiveWorktreeRow, LockHolder, active_worktrees, lock_diagnostic,
};
use wefton_policy_rules::rbac::AgentRole;

fn minimal_agent(
    id: &str,
    status: AgentStatus,
    worktree: Option<&str>,
    turn: Option<CurrentTurn>,
) -> AgentRecord {
    AgentRecord {
        id: id.to_string(),
        project_id: "project".to_string(),
        name: None,
        role: AgentRole::Worker,
        runtime_plugin_id: "cursor".to_string(),
        model_id: None,
        model_selection: ModelSelection {
            model: ModelSelectionSource::Route,
            effort: ModelSelectionSource::Route,
        },
        effort: None,
        parent_agent_id: None,
        spawned_by_agent_id: None,
        permissions: Vec::new(),
        worktree: worktree.map(str::to_string),
        worktree_of: None,
        purpose: None,
        options: None,
        refs: Vec::new(),
        status,
        created_at: UNIX_EPOCH,
        current_turn: turn,
        retired_at: None,
        retired_by: None,
    }
}

fn turn(write: bool, run_id: Option<&str>) -> CurrentTurn {
    CurrentTurn {
        turn_id: "turn_1".to_string(),
        session_id: "sess_1".to_string(),
        message_id: "msg_1".to_string(),
        started_at: UNIX_EPOCH + Duration::from_secs(1),
        last_event_at: None,
        write,
        run_id: run_id.map(str::to_string),
        owner_epoch: None,
    }
}

fn lock_owner() -> AgentLockRecord {
    AgentLockRecord {
        agent_id: "agent_a".to_string(),
        project_id: "project".to_string(),
        kind: "session".to_string(),
        pid: 42,
        token: "token".to_string(),
        started_at: UNIX_EPOCH + Duration::from_secs(2),
    }
}

fn running_run(agent_id: &str, run_id: &str) -> RunRow {
    RunRow {
        run_id: run_id.to_string(),
        agent_id: agent_id.to_string(),
        agent_name: "Agent A".to_string(),
        state: RunState::Running,
        exit: None,
        held: false,
        request: None,
        reply: None,
        task: None,
        reason_code: None,
        next_step: None,
        log_path: None,
        pid: None,
        failure_summary: None,
    }
}

#[test]
fn f26_runtime_dispatch_diag_worktrees_empty() {
    assert!(active_worktrees(&[]).is_empty());
}

#[test]
fn f26_runtime_dispatch_diag_read_only_worktree() {
    let agents = vec![minimal_agent(
        "reader",
        AgentStatus::Busy,
        Some("/tmp/repo"),
        Some(turn(false, None)),
    )];
    assert!(active_worktrees(&agents).is_empty());
}

#[test]
fn f26_runtime_dispatch_diag_missing_worktree() {
    let agents = vec![minimal_agent(
        "writer",
        AgentStatus::Busy,
        None,
        Some(turn(true, None)),
    )];
    assert!(active_worktrees(&agents).is_empty());
}

#[test]
fn f26_runtime_dispatch_diag_worktrees() {
    let mut writer = minimal_agent(
        "writer",
        AgentStatus::Busy,
        Some("/tmp/repo"),
        Some(turn(true, Some("run_1"))),
    );
    writer.name = Some("A".to_string());
    let agents = vec![
        writer,
        minimal_agent(
            "reader",
            AgentStatus::Busy,
            Some("/tmp/repo"),
            Some(turn(false, None)),
        ),
        minimal_agent(
            "idle",
            AgentStatus::Idle,
            Some("/tmp/repo"),
            Some(turn(true, None)),
        ),
        minimal_agent(
            "retired",
            AgentStatus::Retired,
            Some("/tmp/repo"),
            Some(turn(true, None)),
        ),
    ];
    let rows = active_worktrees(&agents);
    assert_eq!(rows, vec![ActiveWorktreeRow {
        reason_code: "worktree_write_active".to_string(),
        worktree: "/tmp/repo".to_string(),
        agent_id: "writer".to_string(),
        agent_name: "A".to_string(),
        run_id: Some("run_1".to_string()),
        started_at: UNIX_EPOCH + Duration::from_secs(1),
        message_id: "msg_1".to_string(),
        message: "worktree /tmp/repo is being modified by A (run run_1)".to_string(),
        next_step: "Wait for the write turn to finish before running host-side tests or builds in this worktree.".to_string(),
    }]);
}

#[test]
fn f26_runtime_dispatch_diag_unknown_holder() {
    let agent = minimal_agent("agent_a", AgentStatus::Busy, None, None);
    let diag = lock_diagnostic(&agent, None, &[]);
    assert!(diag.holder.is_none());
}

#[test]
fn f26_runtime_dispatch_diag_agent_id() {
    let agent = minimal_agent("agent_a", AgentStatus::Busy, None, None);
    let owner = lock_owner();
    let diag = lock_diagnostic(&agent, Some(&owner), &[]);
    assert_eq!(
        diag.holder.as_ref().map(|holder| holder.agent_id.as_str()),
        Some("agent_a")
    );
}

#[test]
fn f26_runtime_dispatch_diag_owner() {
    let agent = minimal_agent("agent_a", AgentStatus::Busy, None, None);
    let owner = lock_owner();
    let diag = lock_diagnostic(&agent, Some(&owner), &[]);
    assert_eq!(diag.holder.as_ref().map(|holder| holder.pid), Some(42));
}

#[test]
fn f26_runtime_dispatch_diag_empty_runs() {
    let agent = minimal_agent("agent_a", AgentStatus::Busy, None, None);
    let diag = lock_diagnostic(&agent, None, &[]);
    assert!(diag.holder.is_none());
}

#[test]
fn f26_runtime_dispatch_diag_matching_run() {
    let agent = minimal_agent("agent_a", AgentStatus::Busy, None, None);
    let owner = lock_owner();
    let runs = vec![running_run("agent_a", "run_1")];
    let diag = lock_diagnostic(&agent, Some(&owner), &runs);
    assert_eq!(
        diag.holder
            .as_ref()
            .and_then(|holder| holder.run_id.as_deref()),
        Some("run_1")
    );
}

#[test]
fn worktree_manual_session_all_fields() {
    let agent = minimal_agent(
        "writer",
        AgentStatus::Busy,
        Some("/fixture"),
        Some(turn(true, None)),
    );
    assert_eq!(active_worktrees(&[agent]), vec![ActiveWorktreeRow {
        reason_code: "worktree_write_active".into(),
        worktree: "/fixture".into(),
        agent_id: "writer".into(),
        agent_name: "writer".into(),
        run_id: None,
        started_at: UNIX_EPOCH + Duration::from_secs(1),
        message_id: "msg_1".into(),
        message: "worktree /fixture is being modified by writer (run manual session)".into(),
        next_step: "Wait for the write turn to finish before running host-side tests or builds in this worktree.".into(),
    }]);
}

#[test]
fn worktree_empty_path() {
    let agent = minimal_agent(
        "writer",
        AgentStatus::Busy,
        Some(""),
        Some(turn(true, None)),
    );
    assert_eq!(active_worktrees(&[agent]), Vec::new());
}

#[test]
fn worktree_missing_turn() {
    let agent = minimal_agent("writer", AgentStatus::Busy, Some("/fixture"), None);
    assert_eq!(active_worktrees(&[agent]), Vec::new());
}

#[test]
fn lock_known_holder_all_fields() {
    let mut agent = minimal_agent(
        "agent_a",
        AgentStatus::Busy,
        None,
        Some(turn(true, Some("run_1"))),
    );
    agent.name = Some("Agent A".into());
    let owner = lock_owner();
    let diag = lock_diagnostic(&agent, Some(&owner), &[]);
    let protection = "The agent session lock protects one agent inbox and conversation from concurrent session hosts.";
    let next = "The message stays queued for the next available session; no resend is needed. Let the holder finish and inspect runner status if it remains held.";
    assert_eq!(diag.reason_code, "lock_busy");
    assert_eq!(
        diag.holder,
        Some(LockHolder {
            agent_id: "agent_a".into(),
            agent_name: "Agent A".into(),
            run_id: None,
            pid: 42,
            since: UNIX_EPOCH + Duration::from_secs(2),
            activity: "processing message msg_1".into(),
        })
    );
    assert_eq!(diag.protection, protection);
    assert_eq!(diag.next_step, next);
    assert_eq!(
        diag.message,
        format!(
            "Lock busy. Held by Agent A, run not recorded, since {:?}: processing message msg_1. {protection} {next}",
            owner.started_at
        )
    );
}

#[test]
fn lock_owner_without_turn() {
    let agent = minimal_agent("agent_a", AgentStatus::Busy, None, None);
    let owner = lock_owner();
    let diag = lock_diagnostic(&agent, Some(&owner), &[]);
    assert_eq!(
        diag.holder.map(|h| h.activity),
        Some("session session host".into())
    );
}

#[test]
fn lock_unknown_even_with_running_run() {
    let agent = minimal_agent("agent_a", AgentStatus::Busy, None, None);
    let diag = lock_diagnostic(&agent, None, &[running_run("agent_a", "run_1")]);
    assert_eq!(diag.reason_code, "lock_busy");
    assert_eq!(diag.holder, None);
    assert_eq!(
        diag.protection,
        "The lock source and holder were not reported by the child."
    );
    assert_eq!(
        diag.next_step,
        "The message stays queued for the next available session; no resend is needed. Let the holder finish and inspect runner status if it remains held."
    );
    assert_eq!(
        diag.message,
        format!(
            "Lock busy. Holder unknown. {} {}",
            diag.protection, diag.next_step
        )
    );
}

#[test]
fn lock_other_agent_is_not_attributed() {
    let agent = minimal_agent("agent_a", AgentStatus::Busy, None, None);
    let mut owner = lock_owner();
    owner.agent_id = "agent_b".into();
    assert_eq!(lock_diagnostic(&agent, Some(&owner), &[]).holder, None);
}

#[test]
fn lock_other_project_is_not_attributed() {
    let agent = minimal_agent("agent_a", AgentStatus::Busy, None, None);
    let mut owner = lock_owner();
    owner.project_id = "other".into();
    assert_eq!(lock_diagnostic(&agent, Some(&owner), &[]).holder, None);
}

#[test]
fn worktree_idle_same_turn() {
    let agent = minimal_agent(
        "writer",
        AgentStatus::Idle,
        Some("/fixture"),
        Some(turn(true, None)),
    );
    assert_eq!(active_worktrees(&[agent]), Vec::new());
}

#[test]
fn worktree_retired_same_turn() {
    let agent = minimal_agent(
        "writer",
        AgentStatus::Retired,
        Some("/fixture"),
        Some(turn(true, None)),
    );
    assert_eq!(active_worktrees(&[agent]), Vec::new());
}

#[test]
fn worktree_reader_same_turn() {
    let agent = minimal_agent(
        "writer",
        AgentStatus::Busy,
        Some("/fixture"),
        Some(turn(false, None)),
    );
    assert_eq!(active_worktrees(&[agent]), Vec::new());
}

#[test]
fn worktree_duplicate_rows_preserve_order() {
    let a = minimal_agent(
        "writer",
        AgentStatus::Busy,
        Some("/fixture"),
        Some(turn(true, None)),
    );
    let b = minimal_agent(
        "second",
        AgentStatus::Busy,
        Some("/other"),
        Some(turn(true, None)),
    );
    let rows = active_worktrees(&[a.clone(), b, a]);
    assert_eq!(rows.len(), 3);
    assert_eq!(
        rows.iter()
            .map(|row| row.agent_id.as_str())
            .collect::<Vec<_>>(),
        vec!["writer", "second", "writer"]
    );
    assert_eq!(rows[0], rows[2]);
}

#[test]
fn worktree_non_ascii_fields_are_preserved() {
    let mut agent = minimal_agent(
        "作業",
        AgentStatus::Busy,
        Some("/工作"),
        Some(turn(true, Some("執行"))),
    );
    agent.name = Some("名".into());
    if let Some(current) = agent.current_turn.as_mut() {
        current.message_id = "訊息".into();
    }
    let rows = active_worktrees(&[agent]);
    assert_eq!(rows, vec![ActiveWorktreeRow {
        reason_code: "worktree_write_active".into(),
        worktree: "/工作".into(),
        agent_id: "作業".into(),
        agent_name: "名".into(),
        run_id: Some("執行".into()),
        started_at: UNIX_EPOCH + Duration::from_secs(1),
        message_id: "訊息".into(),
        message: "worktree /工作 is being modified by 名 (run 執行)".into(),
        next_step: "Wait for the write turn to finish before running host-side tests or builds in this worktree.".into(),
    }]);
}

#[test]
fn worktree_epoch_start_is_preserved() {
    let mut current = turn(true, None);
    current.started_at = UNIX_EPOCH;
    let agent = minimal_agent("writer", AgentStatus::Busy, Some("/fixture"), Some(current));
    let rows = active_worktrees(&[agent]);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].started_at, UNIX_EPOCH);
}

#[test]
fn worktree_name_overrides_id() {
    let mut agent = minimal_agent(
        "writer",
        AgentStatus::Busy,
        Some("/fixture"),
        Some(turn(true, None)),
    );
    agent.name = Some("Alice".into());
    let rows = active_worktrees(&[agent]);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].agent_name, "Alice");
    assert_eq!(
        rows[0].message,
        "worktree /fixture is being modified by Alice (run manual session)"
    );
}

#[test]
fn worktree_run_id_is_preserved() {
    let agent = minimal_agent(
        "writer",
        AgentStatus::Busy,
        Some("/fixture"),
        Some(turn(true, Some("run_1"))),
    );
    let rows = active_worktrees(&[agent]);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].run_id.as_deref(), Some("run_1"));
    assert_eq!(
        rows[0].message,
        "worktree /fixture is being modified by writer (run run_1)"
    );
}

#[test]
fn lock_pid_zero_is_preserved() {
    let agent = minimal_agent("agent_a", AgentStatus::Busy, None, None);
    let mut owner = lock_owner();
    owner.pid = 0;
    let diag = lock_diagnostic(&agent, Some(&owner), &[]);
    assert_eq!(diag.holder.as_ref().map(|h| h.pid), Some(0));
}

#[test]
fn lock_epoch_is_preserved() {
    let agent = minimal_agent("agent_a", AgentStatus::Busy, None, None);
    let mut owner = lock_owner();
    owner.started_at = UNIX_EPOCH;
    let diag = lock_diagnostic(&agent, Some(&owner), &[]);
    assert_eq!(diag.holder.as_ref().map(|h| h.since), Some(UNIX_EPOCH));
}

#[test]
fn lock_owner_kind_is_preserved() {
    let agent = minimal_agent("agent_a", AgentStatus::Busy, None, None);
    let mut owner = lock_owner();
    owner.kind = "runner".into();
    let diag = lock_diagnostic(&agent, Some(&owner), &[]);
    assert_eq!(
        diag.holder.map(|h| h.activity),
        Some("runner session host".into())
    );
}

#[test]
fn lock_matching_owner_with_running_run() {
    let agent = minimal_agent("agent_a", AgentStatus::Busy, None, None);
    let owner = lock_owner();
    let diag = lock_diagnostic(&agent, Some(&owner), &[running_run("agent_a", "run_1")]);
    assert_eq!(diag.holder.as_ref().map(|h| h.pid), Some(42));
    assert_eq!(
        diag.holder.as_ref().and_then(|h| h.run_id.as_deref()),
        Some("run_1")
    );
}

#[test]
fn lock_owner_name_falls_back_to_agent_id() {
    let agent = minimal_agent("agent_a", AgentStatus::Busy, None, None);
    let owner = lock_owner();
    let diag = lock_diagnostic(&agent, Some(&owner), &[]);
    assert_eq!(
        diag.holder.as_ref().map(|h| h.agent_name.as_str()),
        Some("agent_a")
    );
    assert_eq!(
        diag.holder.as_ref().map(|h| h.activity.as_str()),
        Some("session session host")
    );
}

#[test]
fn lock_other_runs_are_not_attributed() {
    let agent = minimal_agent("agent_a", AgentStatus::Busy, None, None);
    let owner = lock_owner();
    let diag = lock_diagnostic(&agent, Some(&owner), &[running_run("agent_b", "run_2")]);
    assert_eq!(diag.holder.as_ref().map(|h| h.pid), Some(42));
    assert_eq!(diag.holder.as_ref().and_then(|h| h.run_id.as_deref()), None);
}

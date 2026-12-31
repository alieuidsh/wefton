#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveWorktreeRow {
    pub reason_code: String,
    pub worktree: String,
    pub agent_id: String,
    pub agent_name: String,
    pub run_id: Option<String>,
    pub started_at: std::time::SystemTime,
    pub message_id: String,
    pub message: String,
    pub next_step: String,
}

pub fn active_worktrees(
    agents: &[crate::agent_registry::AgentRecord],
) -> Vec<crate::runtime_dispatch_diag::ActiveWorktreeRow> {
    agents.iter().filter_map(|agent| {
        let worktree = agent.worktree.as_deref().filter(|path| !path.is_empty())?;
        let turn = agent.current_turn.as_ref().filter(|turn| {
            turn.write && agent.status == crate::agent_registry::AgentStatus::Busy
        })?;
        let name = agent.name.as_deref().unwrap_or(&agent.id);
        let run_label = turn.run_id.as_deref().unwrap_or("manual session");
        Some(ActiveWorktreeRow {
            reason_code: "worktree_write_active".to_string(),
            worktree: worktree.to_string(),
            agent_id: agent.id.clone(),
            agent_name: name.to_string(),
            run_id: turn.run_id.clone(),
            started_at: turn.started_at,
            message_id: turn.message_id.clone(),
            message: format!("worktree {worktree} is being modified by {name} (run {run_label})"),
            next_step: "Wait for the write turn to finish before running host-side tests or builds in this worktree.".to_string(),
        })
    }).collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockHolder {
    pub agent_id: String,
    pub agent_name: String,
    pub run_id: Option<String>,
    pub pid: u32,
    pub since: std::time::SystemTime,
    pub activity: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockDiagnostic {
    pub reason_code: String,
    pub holder: Option<crate::runtime_dispatch_diag::LockHolder>,
    pub protection: String,
    pub next_step: String,
    pub message: String,
}

pub fn lock_diagnostic(
    agent: &crate::agent_registry::AgentRecord,
    owner: Option<&crate::agent_lock::AgentLockRecord>,
    runs: &[crate::agent_dispatch::RunRow],
) -> crate::runtime_dispatch_diag::LockDiagnostic {
    let owner =
        owner.filter(|lock| lock.agent_id == agent.id && lock.project_id == agent.project_id);
    let protection = if owner.is_some() {
        "The agent session lock protects one agent inbox and conversation from concurrent session hosts.".to_string()
    } else {
        "The lock source and holder were not reported by the child.".to_string()
    };
    let next_step = "The message stays queued for the next available session; no resend is needed. Let the holder finish and inspect runner status if it remains held.".to_string();

    let holder = owner.map(|owner| {
        let name = agent.name.as_deref().unwrap_or(&agent.id);
        let activity = if let Some(turn) = agent.current_turn.as_ref() {
            format!("processing message {}", turn.message_id)
        } else {
            format!("{} session host", owner.kind)
        };
        LockHolder {
            agent_id: agent.id.clone(),
            agent_name: name.to_string(),
            run_id: runs
                .iter()
                .find(|run| {
                    run.agent_id == agent.id
                        && run.state == crate::agent_dispatch::RunState::Running
                })
                .map(|run| run.run_id.clone()),
            pid: owner.pid,
            since: owner.started_at,
            activity,
        }
    });

    let message = if let Some(ref h) = holder {
        let run_label = h.run_id.as_deref().unwrap_or("not recorded");
        format!(
            "Lock busy. Held by {}, run {run_label}, since {:?}: {}. {protection} {next_step}",
            h.agent_name, h.since, h.activity
        )
    } else {
        format!("Lock busy. Holder unknown. {protection} {next_step}")
    };

    LockDiagnostic {
        reason_code: "lock_busy".to_string(),
        holder,
        protection,
        next_step,
        message,
    }
}

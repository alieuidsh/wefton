use super::*;
use wefton_execution_ports::process::SignalTarget;

const STALL_MS: u64 = 120_000;
const DEFAULT_STALL_MS: u64 = 30 * 60 * 1_000;
const DEFAULT_STALL_KILL_MINUTES: u64 = 60;
const MAX_STALL_MS: u64 = 86_400_000;
const MAX_STALL_KILL_MINUTES: u64 = 1440;
/// A tree that keeps working is left alone this long without a message: six
/// hours covers a full build with its tests many times over.
const DEFAULT_STALL_BUSY_KILL_MINUTES: u64 = 360;
const STALL_KILL_GRACE_MS: u64 = 10_000;
const STALL_KILL_POLL_MS: u64 = 100;
const STALL_KILL_SETTLE_MS: u64 = 2_000;
const AUDIT_STALL_NOTICE: &str = "runner.stall_notice";
const AUDIT_STALL_KILLED: &str = "runner.stall_killed";
const AUDIT_STALL_BUSY_STOP: &str = "runner.stall_busy_stop";
const AUDIT_STALL_KILL_FAILED: &str = "runner.stall_kill_failed";
const AUDIT_STALL_ROW_FAILED: &str = "runner.stall_row_failed";
const ESCALATION_REASON_STALL: &str = "stall";
const COLL_AGENTS: &str = "agents";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StallConfig {
    pub stall_ms: u64,
    pub stall_kill_minutes: u64,
    #[allow(missing_docs)]
    pub stall_kill_grace_ms: u64,
    /// The limit for a silent session whose process tree keeps working;
    /// 0: none.
    pub stall_busy_kill_minutes: u64,
}

pub fn stall_config_of(limits: &JsonValue) -> StallConfig {
    StallConfig {
        stall_ms: resolve_stall_ms(limits),
        stall_kill_minutes: resolve_stall_kill_minutes(limits),
        stall_kill_grace_ms: resolve_stall_kill_grace_ms(limits),
        stall_busy_kill_minutes: resolve_stall_busy_kill_minutes(limits),
    }
}

pub fn installed_stall_config_of(limits: &JsonValue) -> StallConfig {
    if cfg!(feature = "stall-zero-b") {
        let policy = wefton_policy_rules::policy_limits::stall_zero_policy(limits);
        for warning in &policy.warnings {
            wefton_foundation::eprintln_clean!(
                "stall_policy_adjusted: {warning} / 安全設定無效或超出允許範圍，已調整。"
            );
        }
        return StallConfig {
            stall_ms: policy.stall_minutes * 60_000,
            stall_kill_minutes: policy.stall_minutes * 2,
            stall_kill_grace_ms: resolve_stall_kill_grace_ms(limits),
            stall_busy_kill_minutes: resolve_stall_busy_kill_minutes(limits),
        };
    }
    stall_config_of(limits)
}

pub fn default_stall_config() -> StallConfig {
    StallConfig {
        stall_ms: DEFAULT_STALL_MS,
        stall_kill_minutes: DEFAULT_STALL_KILL_MINUTES,
        stall_kill_grace_ms: STALL_KILL_GRACE_MS,
        stall_busy_kill_minutes: DEFAULT_STALL_BUSY_KILL_MINUTES,
    }
}

fn resolve_stall_busy_kill_minutes(limits: &JsonValue) -> u64 {
    match runner_setting(limits, "stall_busy_kill_minutes") {
        Some(value) if value <= MAX_STALL_KILL_MINUTES => value,
        _ => DEFAULT_STALL_BUSY_KILL_MINUTES,
    }
}

fn resolve_stall_kill_grace_ms(limits: &JsonValue) -> u64 {
    match runner_setting(limits, "stallKillGraceMs") {
        Some(value) if (1..=STALL_KILL_GRACE_MS).contains(&value) => value,
        _ => STALL_KILL_GRACE_MS,
    }
}

fn resolve_stall_ms(limits: &JsonValue) -> u64 {
    match runner_setting(limits, "stallMs") {
        Some(value) if (1..=MAX_STALL_MS).contains(&value) => value,
        _ => DEFAULT_STALL_MS,
    }
}

fn resolve_stall_kill_minutes(limits: &JsonValue) -> u64 {
    match runner_setting(limits, "stall_kill_minutes") {
        Some(value) if value <= MAX_STALL_KILL_MINUTES => value,
        _ => DEFAULT_STALL_KILL_MINUTES,
    }
}

fn runner_setting(limits: &JsonValue, key: &str) -> Option<u64> {
    match limits {
        JsonValue::Object(top) => match top.get("runner") {
            Some(JsonValue::Object(section)) => match section.get(key) {
                Some(JsonValue::Number(number)) => number.as_u64(),
                _ => None,
            },
            _ => None,
        },
        _ => None,
    }
}

fn stall_cfg(runner: &RunnerService) -> StallConfig {
    runner.stall.clone().unwrap_or_else(default_stall_config)
}

pub fn stalled_threshold_ms(runner: &RunnerService) -> u64 {
    if runner.typed_liveness {
        stall_cfg(runner).stall_ms
    } else {
        STALL_MS
    }
}

pub fn stall_kill_minutes_of(runner: &RunnerService) -> u64 {
    stall_cfg(runner).stall_kill_minutes
}

pub fn stall_kill_by_runtime(
    runner: &RunnerService,
    project_id: &str,
) -> Result<BTreeMap<String, u64>, WeftonError> {
    let minutes = stall_kill_minutes_of(runner);
    let store = runner._state.store();
    let agents = store.list(COLL_AGENTS, &|record| {
        field_str(record, "projectId").as_deref() == Some(project_id)
    })?;
    let mut by_runtime = BTreeMap::new();
    for agent in agents {
        if let Some(runtime) = field_str(&agent, "runtimePluginId")
            && !runtime.is_empty()
            && crate::agent_registry::has_seat_runtime(
                &runtime,
                field_str(&agent, "role").is_some_and(|r| r.eq_ignore_ascii_case("leader")),
            )
        {
            by_runtime.insert(runtime, minutes);
        }
    }
    Ok(by_runtime)
}

pub fn stall_round(runner: &RunnerService, project_id: &str) -> Result<(), WeftonError> {
    if runner.typed_liveness {
        return Ok(());
    }
    let now = now_ms(runner, project_id)?;
    let rows = runner._state.store().list(COLL_RUNNING, &|record| {
        field_str(record, "project_id").as_deref() == Some(project_id)
    })?;
    for row in rows {
        if let Err(error) = stall_row(runner, project_id, &row, now) {
            let agent = field_str(&row, "agent_id").unwrap_or_default();
            let reason = error
                .details
                .get("reason")
                .and_then(|value| match value {
                    JsonValue::String(reason) => Some(reason.clone()),
                    _ => None,
                })
                .unwrap_or_else(|| error.message.clone());
            let _ = super::daemon::record_audit(
                runner,
                "system:runner",
                AUDIT_STALL_ROW_FAILED,
                project_id,
                BTreeMap::from([
                    ("agent".into(), JsonValue::String(agent)),
                    ("reason".into(), JsonValue::String(reason)),
                ]),
            );
            wefton_foundation::eprintln_clean!(
                "runner stall row failed, retried next round / runner 停滯列處理失敗，下一輪重試"
            );
        }
    }
    Ok(())
}

fn row_activity_ms(row: &StoredRecord) -> Option<u64> {
    field_u64(row, "last_activity_ms")
        .or_else(|| field_u64(row, "last_activity_at"))
        .or_else(|| field_u64(row, "started_ms"))
        .or_else(|| field_u64(row, "started_at"))
}

fn notice_key(agent_id: &str, pid: u32, started_ms: u64) -> String {
    format!("stall:{agent_id}:{pid}:{started_ms}")
}

fn started_ms_of(row: &StoredRecord) -> u64 {
    field_u64(row, "started_ms")
        .or_else(|| field_u64(row, "started_at"))
        .unwrap_or(0)
}

fn notice_recorded(
    runner: &RunnerService,
    project_id: &str,
    key: &str,
) -> Result<bool, WeftonError> {
    Ok(runner
        ._state
        .store()
        .get(COLL_ESCALATION, &format!("{project_id}:{key}"))?
        .is_some())
}

fn idle_minutes(idle_ms: u64) -> u64 {
    idle_ms.div_ceil(60_000)
}

fn stall_who(
    runner: &RunnerService,
    agent_id: &str,
    row_runtime: Option<String>,
) -> Result<String, WeftonError> {
    let agent = runner._state.store().get(COLL_AGENTS, agent_id)?;
    let name = agent
        .as_ref()
        .and_then(|record| field_str(record, "name"))
        .filter(|name| !name.is_empty());
    let runtime = agent
        .as_ref()
        .and_then(|record| field_str(record, "runtimePluginId"))
        .filter(|runtime| !runtime.is_empty())
        .or(row_runtime)
        .filter(|runtime| !runtime.is_empty());
    let mut who = match name {
        Some(name) if name != agent_id => format!("{name} ({agent_id})"),
        _ => agent_id.to_string(),
    };
    if let Some(runtime) = runtime {
        who.push_str(&format!(", runtime {runtime}"));
    }
    Ok(who)
}

#[allow(clippy::too_many_arguments)]
fn ensure_notice(
    runner: &RunnerService,
    project_id: &str,
    key: &str,
    agent_id: &str,
    pid: u32,
    idle_ms: u64,
    row: &StoredRecord,
) -> Result<(), WeftonError> {
    if notice_recorded(runner, project_id, key)? {
        return Ok(());
    }
    let who = wefton_foundation::redact::scrub_secrets(
        &stall_who(runner, agent_id, field_str(row, "runtime"))?,
        &wefton_foundation::redact::held_value_registry(),
    );
    let minutes = idle_minutes(idle_ms);
    // The runner stops the stall itself at `stall_kill_minutes` idle unless
    // fresh tree work is pending; the leader only needs to know when, and
    // how to stop it earlier.
    let kill_minutes = stall_kill_minutes_of(runner);
    let stop = wefton_foundation::next_command::PrintedCommand::wefton(&["session", "stop"])
        .flag("agent", agent_id);
    let text = if kill_minutes == 0 {
        format!(
            "stall_notice: Agent {who} has stalled ({minutes} min idle). Automatic stop is disabled, so it stays until you run `{stop}` / 代理 {who} 的工作階段已停滯（已 {minutes} 分鐘無活動）。自動停止已關閉，它會一直留著，直到你執行 `{stop}`。"
        )
    } else {
        let rest = kill_minutes.saturating_sub(minutes);
        format!(
            "stall_notice: Agent {who} has stalled ({minutes} min idle). It will be stopped automatically at {kill_minutes} min idle (about {rest} min from now) unless it wakes; to stop it earlier, run `{stop}` / 代理 {who} 的工作階段已停滯（已 {minutes} 分鐘無活動）。它會在閒置滿 {kill_minutes} 分鐘時自動停止（約 {rest} 分鐘後），除非它先醒來；要提早停止，請執行 `{stop}`。"
        )
    };
    super::daemon::queue_leader_notice(
        runner,
        project_id,
        AUDIT_STALL_NOTICE,
        "system:runner",
        ESCALATION_REASON_STALL,
        notice_data(row, agent_id, pid, idle_ms),
        wefton_state_ports::leader_inbox::Notice {
            id: key.into(),
            kind: "stall_notice".into(),
            agent: agent_id.into(),
            text,
            at_ms: now_ms(runner, project_id)?,
        },
    )
}

fn notice_data(
    row: &StoredRecord,
    agent_id: &str,
    pid: u32,
    idle_ms: u64,
) -> BTreeMap<String, JsonValue> {
    let mut data = BTreeMap::new();
    data.insert("agent".into(), JsonValue::String(agent_id.to_string()));
    data.insert(
        "pid".into(),
        JsonValue::Number(JsonNumber::Unsigned(u64::from(pid))),
    );
    data.insert(
        "minutes".into(),
        JsonValue::Number(JsonNumber::Unsigned(idle_minutes(idle_ms))),
    );
    if let Some(message_id) = field_str(row, "message_id") {
        data.insert("message_id".into(), JsonValue::String(message_id));
    }
    data
}

enum SignalOutcome {
    Signaled,
    AlreadyGone,
    Failed(String),
}

fn error_reason(error: &WeftonError) -> String {
    error
        .details
        .get("reason")
        .and_then(|value| match value {
            JsonValue::String(reason) => Some(reason.clone()),
            _ => None,
        })
        .unwrap_or_else(|| error.message.clone())
}

/// A recorded process as a signal's target; `None` where no start was
/// recorded, which the stall kill never signals.
fn recorded(pid: u32, started_ms: Option<u64>) -> Option<SignalTarget> {
    let started =
        std::time::UNIX_EPOCH.checked_add(std::time::Duration::from_millis(started_ms?))?;
    Some(SignalTarget::Recorded { pid, started })
}

fn signal_child(
    runner: &RunnerService,
    pid: u32,
    started_ms: Option<u64>,
    force: bool,
) -> SignalOutcome {
    let Some(target) = recorded(pid, started_ms) else {
        return SignalOutcome::Failed("pid_identity_unconfirmed".to_string());
    };
    match runner._process.signal_tree(&target, force) {
        Ok(true) => SignalOutcome::Signaled,
        Ok(false) => SignalOutcome::AlreadyGone,
        Err(error) => SignalOutcome::Failed(error_reason(&error)),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TreeLiveness {
    Gone,
    Alive,
    Unknown,
}

fn classify_liveness(
    probe: Result<bool, WeftonError>,
    zombie: Result<bool, WeftonError>,
) -> TreeLiveness {
    match probe {
        Err(_) => TreeLiveness::Unknown,
        Ok(false) => TreeLiveness::Gone,
        Ok(true) => match zombie {
            Ok(true) => TreeLiveness::Gone,
            _ => TreeLiveness::Alive,
        },
    }
}

fn tree_liveness(runner: &RunnerService, pid: u32) -> TreeLiveness {
    if pid == 0 {
        return TreeLiveness::Gone;
    }
    classify_liveness(
        runner._probe.is_pid_alive(pid),
        runner._process.process_zombie(pid),
    )
}

fn members_liveness(runner: &RunnerService, members: &[u32]) -> TreeLiveness {
    let mut unknown = false;
    for member in members {
        match classify_liveness(
            runner._probe.is_pid_alive(*member),
            runner._process.process_zombie(*member),
        ) {
            TreeLiveness::Alive => return TreeLiveness::Alive,
            TreeLiveness::Unknown => unknown = true,
            TreeLiveness::Gone => {}
        }
    }
    if unknown {
        TreeLiveness::Unknown
    } else {
        TreeLiveness::Gone
    }
}

fn poll_tree_gone(runner: &RunnerService, members: &[u32], total_ms: u64) -> bool {
    let mut waited = 0u64;
    loop {
        if members_liveness(runner, members) == TreeLiveness::Gone {
            return true;
        }
        if waited >= total_ms {
            return false;
        }
        runner._clock.sleep(STALL_KILL_POLL_MS);
        waited = waited.saturating_add(STALL_KILL_POLL_MS);
    }
}

fn report_kill_failure(
    runner: &RunnerService,
    project_id: &str,
    agent_id: &str,
    pid: u32,
    reason: &str,
) {
    let _ = super::daemon::record_audit(
        runner,
        "system:runner",
        AUDIT_STALL_KILL_FAILED,
        project_id,
        BTreeMap::from([
            ("agent".into(), JsonValue::String(agent_id.to_string())),
            (
                "pid".into(),
                JsonValue::Number(JsonNumber::Unsigned(u64::from(pid))),
            ),
            ("reason".into(), JsonValue::String(reason.to_string())),
        ]),
    );
    wefton_foundation::eprintln_clean!(
        "runner stall stop failed ({reason}), retried next round / runner 停滯終止失敗（{reason}），下一輪重試"
    );
}

pub(super) fn release_agent(
    store: &dyn wefton_state_ports::store::StorePort,
    row: &StoredRecord,
    agent_id: &str,
) -> Result<(), WeftonError> {
    let row_message = field_str(row, "message_id");
    for _ in 0..2 {
        let Some(agent) = store.get(COLL_AGENTS, agent_id)? else {
            return Ok(());
        };
        let busy = field_str(&agent, "status").as_deref() == Some("BUSY");
        let consuming = match agent.fields.get("currentTurn") {
            Some(JsonValue::Object(turn)) => match turn.get("messageId") {
                Some(JsonValue::String(id)) => Some(id.clone()),
                _ => None,
            },
            _ => None,
        };
        let holds_turn = match (&consuming, &row_message) {
            (Some(current), Some(row_message)) => current == row_message,
            _ => false,
        };
        if (!busy || consuming.is_some()) && !holds_turn {
            return Ok(());
        }
        match store.update(
            COLL_AGENTS,
            agent_id,
            Some(agent.version),
            &mut |record| {
                if field_str(record, "status").as_deref() == Some("BUSY") {
                    record
                        .fields
                        .insert("status".into(), JsonValue::String("IDLE".into()));
                }
                let consuming = match record.fields.get("currentTurn") {
                    Some(JsonValue::Object(turn)) => match turn.get("messageId") {
                        Some(JsonValue::String(id)) => Some(id.clone()),
                        _ => None,
                    },
                    _ => None,
                };
                if matches!((&consuming, &row_message), (Some(current), Some(expected)) if current == expected)
                {
                    record.fields.remove("currentTurn");
                }
                Ok(Some(record.clone()))
            },
        ) {
            Ok(_) => return Ok(()),
            Err(error)
                if error.code == ErrorCode::Conflict || error.code == ErrorCode::NotFound =>
            {
                continue;
            }
            Err(error) => return Err(error),
        }
    }
    Err(err(
        ErrorCode::Conflict,
        "agent release raced another writer",
        BTreeMap::from([(
            "reason".into(),
            JsonValue::String("agent_release_conflict".into()),
        )]),
    ))
}

fn finalize_dead(
    runner: &RunnerService,
    _project_id: &str,
    row: &StoredRecord,
    agent_id: &str,
    _pid: u32,
) -> Result<(), WeftonError> {
    let _ = agent_id;
    super::interrupted::settle_interrupted_turn(runner, row).map(|_| ())
}

struct SnapshotMember {
    pid: u32,
    started_ms: Option<u64>,
}

fn snapshot_tree(runner: &RunnerService, pid: u32) -> Result<Vec<SnapshotMember>, WeftonError> {
    let members = runner._process.tree_members(pid)?;
    Ok(members
        .into_iter()
        .map(|member| SnapshotMember {
            pid: member,
            started_ms: super::daemon::query_process_started_at(runner, member).unwrap_or(None),
        })
        .collect())
}

/// Whether a signal may go to a member of the snapshot: the host's proof for
/// its own start identities, else the window for the rest.
fn member_proven(runner: &RunnerService, saved_ms: Option<u64>, current_ms: Option<u64>) -> bool {
    let found = saved_ms
        .zip(current_ms)
        .and_then(|(saved, current)| runner._host.compare_start(saved, current));
    match found {
        Some(found) => found == wefton_execution_ports::runner_host::StartComparison::Same,
        None => member_identity_verified(saved_ms, current_ms),
    }
}

fn member_identity_verified(saved_ms: Option<u64>, current_ms: Option<u64>) -> bool {
    match (saved_ms, current_ms) {
        (Some(saved), Some(current)) => current.abs_diff(saved) <= 2_000,
        _ => false,
    }
}

fn signal_snapshot_force(
    runner: &RunnerService,
    snapshot: &[SnapshotMember],
    own: u32,
) -> SignalOutcome {
    let mut failure: Option<WeftonError> = None;
    for member in snapshot.iter().rev() {
        if member.pid < 2 || member.pid == own {
            continue;
        }
        match members_liveness(runner, &[member.pid]) {
            TreeLiveness::Gone => {}
            TreeLiveness::Unknown => {
                return SignalOutcome::Failed("member_identity_unconfirmed".to_string());
            }
            TreeLiveness::Alive => {
                let current =
                    super::daemon::query_process_started_at(runner, member.pid).unwrap_or(None);
                if !member_proven(runner, member.started_ms, current) {
                    match current {
                        Some(_) => continue,
                        None => {
                            return SignalOutcome::Failed(
                                "member_identity_unconfirmed".to_string(),
                            );
                        }
                    }
                }
                let Some(target) = recorded(member.pid, current) else {
                    continue;
                };
                match runner._process.signal_process(&target, true) {
                    Ok(true) | Ok(false) => {}
                    Err(error) => {
                        if failure.is_none() {
                            failure = Some(error);
                        }
                    }
                }
            }
        }
    }
    if let Some(error) = failure {
        return SignalOutcome::Failed(error_reason(&error));
    }
    SignalOutcome::Signaled
}

fn kill_stalled(
    runner: &RunnerService,
    project_id: &str,
    row: &StoredRecord,
    agent_id: &str,
    pid: u32,
    started: Option<u64>,
    idle_ms: u64,
) -> Result<(), WeftonError> {
    match super::daemon::process_identity_status(runner, pid, started)? {
        ProcessIdentity::Match => {}
        ProcessIdentity::Dead | ProcessIdentity::Mismatch => {
            return Ok(());
        }
        ProcessIdentity::Unconfirmed
        | ProcessIdentity::Possible
        | ProcessIdentity::PidOnlyAlive => {
            report_kill_failure(
                runner,
                project_id,
                agent_id,
                pid,
                "pid_identity_unconfirmed",
            );
            return Ok(());
        }
    }

    let snapshot = match snapshot_tree(runner, pid) {
        Ok(snapshot) => snapshot,
        Err(error) => {
            report_kill_failure(runner, project_id, agent_id, pid, &error_reason(&error));
            return Ok(());
        }
    };
    let members: Vec<u32> = snapshot.iter().map(|member| member.pid).collect();
    match signal_child(runner, pid, started, false) {
        SignalOutcome::AlreadyGone => {
            if members_liveness(runner, &members) == TreeLiveness::Gone {
                if notice_recorded(
                    runner,
                    project_id,
                    &notice_key(agent_id, pid, started_ms_of(row)),
                )? {
                    finalize_dead(runner, project_id, row, agent_id, pid)?;
                }
            } else {
                report_kill_failure(runner, project_id, agent_id, pid, "pid_gone_race");
            }
            return Ok(());
        }
        SignalOutcome::Failed(reason) => {
            report_kill_failure(runner, project_id, agent_id, pid, &reason);
            return Ok(());
        }
        SignalOutcome::Signaled => {}
    }
    if poll_tree_gone(runner, &members, stall_cfg(runner).stall_kill_grace_ms) {
        audit_killed(runner, project_id, agent_id, pid, idle_ms)?;
        return finalize_dead(runner, project_id, row, agent_id, pid);
    }

    let own = match super::daemon::self_pid(runner, project_id) {
        Ok(own) => own,
        Err(error) => {
            report_kill_failure(runner, project_id, agent_id, pid, &error_reason(&error));
            return Ok(());
        }
    };
    match signal_snapshot_force(runner, &snapshot, own) {
        SignalOutcome::Signaled | SignalOutcome::AlreadyGone => {}
        SignalOutcome::Failed(reason) => {
            report_kill_failure(runner, project_id, agent_id, pid, &reason);
            return Ok(());
        }
    }
    if poll_tree_gone(runner, &members, STALL_KILL_SETTLE_MS) {
        audit_killed(runner, project_id, agent_id, pid, idle_ms)?;
        return finalize_dead(runner, project_id, row, agent_id, pid);
    }
    report_kill_failure(runner, project_id, agent_id, pid, "process_still_alive");
    Ok(())
}

fn audit_killed(
    runner: &RunnerService,
    project_id: &str,
    agent_id: &str,
    pid: u32,
    idle_ms: u64,
) -> Result<(), WeftonError> {
    super::daemon::record_audit(
        runner,
        "system:runner",
        AUDIT_STALL_KILLED,
        project_id,
        BTreeMap::from([
            ("agent".into(), JsonValue::String(agent_id.to_string())),
            (
                "pid".into(),
                JsonValue::Number(JsonNumber::Unsigned(u64::from(pid))),
            ),
            (
                "minutes".into(),
                JsonValue::Number(JsonNumber::Unsigned(idle_minutes(idle_ms))),
            ),
        ]),
    )
}

fn stall_row(
    runner: &RunnerService,
    project_id: &str,
    row: &StoredRecord,
    now: u64,
) -> Result<(), WeftonError> {
    let agent_id = field_str(row, "agent_id").unwrap_or_default();
    if agent_id.is_empty() {
        return Ok(());
    }
    let pid = field_pid(row, "pid").unwrap_or(0);
    let started = field_u64(row, "process_started_at");
    let started_ms = started_ms_of(row);
    let key = notice_key(&agent_id, pid, started_ms);
    match tree_liveness(runner, pid) {
        TreeLiveness::Gone => {
            if notice_recorded(runner, project_id, &key)? {
                finalize_dead(runner, project_id, row, &agent_id, pid)?;
            }
            return Ok(());
        }
        TreeLiveness::Unknown => return Ok(()),
        TreeLiveness::Alive => {}
    }
    let Some(message_at) = row_activity_ms(row) else {
        return Ok(());
    };
    let silent =
        super::tree_activity::elapsed(runner, project_id, &agent_id, "silent", message_at, now)?;
    let work = if silent >= super::tree_activity::SAMPLE_EVERY_MS {
        super::tree_activity::observe(runner, project_id, &agent_id, pid, started_ms, silent, now)?
    } else {
        super::tree_activity::TreeWork::Unreadable
    };
    // Nothing to compare with yet: the notice goes out as ever, a stop waits
    // for the next round.
    let pending = matches!(work, super::tree_activity::TreeWork::Pending);
    let worked = match work {
        super::tree_activity::TreeWork::Seen(worked) => worked,
        _ => None,
    }
    .filter(|worked| *worked > message_at);
    let idle = match worked {
        Some(worked) => {
            super::tree_activity::elapsed(runner, project_id, &agent_id, "idle", worked, now)?
        }
        None => silent,
    };
    let kill_minutes = stall_kill_minutes_of(runner);
    let busy_minutes = stall_cfg(runner).stall_busy_kill_minutes;
    // Working, but silent beyond every build or test run.
    if worked.is_some()
        && kill_minutes != 0
        && busy_minutes != 0
        && silent >= busy_minutes.saturating_mul(60_000)
    {
        // A notice that cannot be written does not keep the tree alive.
        if let Err(error) = busy_stop_notice(runner, project_id, &key, &agent_id, pid, silent, row)
        {
            wefton_foundation::eprintln_clean!(
                "stall_notice_failed: {} / 停滯通知失敗",
                error_reason(&error)
            );
        }
        return kill_stalled(runner, project_id, row, &agent_id, pid, started, silent);
    }
    if idle >= stall_cfg(runner).stall_ms {
        ensure_notice(runner, project_id, &key, &agent_id, pid, idle, row)?;
    }
    if !pending && kill_minutes != 0 && idle >= kill_minutes.saturating_mul(60_000) {
        kill_stalled(runner, project_id, row, &agent_id, pid, started, idle)?;
    }
    Ok(())
}

/// Tells the leader why a working tree is stopped.
fn busy_stop_notice(
    runner: &RunnerService,
    project_id: &str,
    key: &str,
    agent_id: &str,
    pid: u32,
    silent_ms: u64,
    row: &StoredRecord,
) -> Result<(), WeftonError> {
    let key = format!("{key}:busy");
    if notice_recorded(runner, project_id, &key)? {
        return Ok(());
    }
    let who = wefton_foundation::redact::scrub_secrets(
        &stall_who(runner, agent_id, field_str(row, "runtime"))?,
        &wefton_foundation::redact::held_value_registry(),
    );
    let minutes = idle_minutes(silent_ms);
    let text = format!(
        "stall_busy_stop: Agent {who} kept its processes busy for {minutes} min without a message; the runner is stopping it. Look for a command that never ends before sending the work again. / 代理 {who} 的程序持續運作，但已 {minutes} 分鐘沒有任何訊息；背景執行器正在停止它。重新派工前請先找出不會結束的指令。"
    );
    super::daemon::queue_leader_notice(
        runner,
        project_id,
        AUDIT_STALL_BUSY_STOP,
        "system:runner",
        ESCALATION_REASON_STALL,
        notice_data(row, agent_id, pid, silent_ms),
        wefton_state_ports::leader_inbox::Notice {
            id: key,
            kind: "stall_notice".into(),
            agent: agent_id.into(),
            text,
            at_ms: now_ms(runner, project_id)?,
        },
    )
}

#[cfg(feature = "stall-zero-b")]
pub(super) fn observe_dispatch(
    runner: &RunnerService,
    store: &dyn wefton_state_ports::store::StorePort,
    ledger: &wefton_state_ports::stall_zero::DispatchLedger<'_>,
    snapshot: &wefton_contracts::stall_zero::LivenessSnapshotV1,
    now: u64,
) -> Result<bool, WeftonError> {
    let Some(started) = snapshot.started_at else {
        return Ok(false);
    };
    observe_dispatch_since(runner, store, ledger, snapshot, started, now)
}

#[cfg(feature = "stall-zero-b")]
pub(super) fn observe_dispatch_since(
    runner: &RunnerService,
    store: &dyn wefton_state_ports::store::StorePort,
    ledger: &wefton_state_ports::stall_zero::DispatchLedger<'_>,
    snapshot: &wefton_contracts::stall_zero::LivenessSnapshotV1,
    started: u64,
    now: u64,
) -> Result<bool, WeftonError> {
    use super::watchdog::STALL_OUTBOX;
    use wefton_contracts::stall_zero::*;
    use wefton_state_ports::stall_zero::{EVENTS, insert, stall_error};

    let dispatch = &snapshot.dispatch;
    let last = snapshot
        .last_progress
        .as_ref()
        .filter(|progress| progress.generation == dispatch.generation);
    let activity = last.map_or(started, |progress| progress.observed_at);
    let threshold = stalled_threshold_ms(runner);
    let idle = now.saturating_sub(activity);
    if idle < threshold {
        return Ok(false);
    }
    let episode = if let Some(last) = last {
        format!("progress-{}", last.source_seq)
    } else {
        "start".into()
    };
    let event_id = format!(
        "stall:{}:{}:{episode}",
        dispatch.dispatch_id, dispatch.generation
    );
    if store.get(EVENTS, &event_id)?.is_none() {
        if store.get(STALL_OUTBOX, &event_id)?.is_none() {
            let leader =
                wefton_state_ports::leader_inbox::leader_of_record(store, &dispatch.project)?
                    .map(|leader| format!("agent:{leader}"));
            let mut alert = super::watchdog::event(
                &dispatch.project,
                &event_id,
                now,
                ProjectEventKind::Stall,
                Some(&dispatch.dispatch_id),
                leader.as_deref(),
            );
            alert.prompt_ref = Some(stall_prompt(dispatch, dispatch.generation));
            ledger.compare_and_swap(
                &dispatch.dispatch_id,
                dispatch.generation,
                &mut |current| {
                    if current != snapshot {
                        return Err(stall_error(ErrorCode::Conflict, "stall evidence changed"));
                    }
                    Ok(())
                },
                vec![insert(STALL_OUTBOX, &event_id, &alert)?],
            )?;
        }
        if let Some(row) = store.get(STALL_OUTBOX, &event_id)? {
            super::watchdog::publish_stall(store, ledger, &row)?;
        }
    }
    Ok(idle >= threshold.saturating_mul(2))
}

#[cfg(feature = "stall-zero-b")]
pub(super) fn stall_prompt(
    dispatch: &wefton_contracts::stall_zero::DispatchV1,
    generation: u64,
) -> String {
    let safe = |s: &str| -> String {
        s.chars()
            .take(128)
            .map(|c| {
                if c.is_ascii_alphanumeric() || "-_:".contains(c) {
                    c
                } else {
                    '_'
                }
            })
            .collect()
    };
    let task = dispatch
        .task_id
        .as_deref()
        .map(safe)
        .unwrap_or_else(|| "none".into());
    format!(
        "stall_detected: Dispatch {} generation {} (task: {}) has stalled. Check its status and coordinate the next action. / 偵測到工作停滯。請確認狀態並協調後續處理。",
        safe(&dispatch.dispatch_id),
        generation,
        task
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits_of(pairs: &[(&str, JsonValue)]) -> JsonValue {
        JsonValue::Object(BTreeMap::from([(
            "runner".to_string(),
            JsonValue::Object(
                pairs
                    .iter()
                    .map(|(key, value)| ((*key).to_string(), value.clone()))
                    .collect(),
            ),
        )]))
    }

    fn unsigned(value: u64) -> JsonValue {
        JsonValue::Number(JsonNumber::Unsigned(value))
    }

    #[test]
    fn stall_config_defaults_without_limits() {
        let config = stall_config_of(&JsonValue::Object(BTreeMap::new()));
        assert_eq!(config.stall_ms, DEFAULT_STALL_MS);
        assert_eq!(config.stall_kill_minutes, DEFAULT_STALL_KILL_MINUTES);
        assert_eq!(config.stall_kill_grace_ms, STALL_KILL_GRACE_MS);
    }

    #[test]
    fn stall_config_reads_small_test_values() {
        let config = stall_config_of(&limits_of(&[
            ("stallMs", unsigned(1_000)),
            ("stall_kill_minutes", unsigned(1)),
            ("stallKillGraceMs", unsigned(500)),
        ]));
        assert_eq!(config.stall_ms, 1_000);
        assert_eq!(config.stall_kill_minutes, 1);
        assert_eq!(config.stall_kill_grace_ms, 500);
    }

    #[test]
    fn stall_config_clamps_out_of_range_values() {
        let config = stall_config_of(&limits_of(&[
            ("stallMs", unsigned(0)),
            ("stall_kill_minutes", unsigned(9_999)),
            ("stallKillGraceMs", unsigned(60_000)),
        ]));
        assert_eq!(config.stall_ms, DEFAULT_STALL_MS);
        assert_eq!(config.stall_kill_minutes, DEFAULT_STALL_KILL_MINUTES);
        assert_eq!(config.stall_kill_grace_ms, STALL_KILL_GRACE_MS);
    }

    #[test]
    fn stall_kill_zero_disables_the_kill() {
        let config = stall_config_of(&limits_of(&[("stall_kill_minutes", unsigned(0))]));
        assert_eq!(config.stall_kill_minutes, 0);
    }

    #[test]
    fn notice_key_names_agent_pid_and_start() {
        assert_eq!(
            notice_key("agent_1", 4242, 1_700_000_000_000),
            "stall:agent_1:4242:1700000000000"
        );
    }

    #[test]
    fn idle_minutes_round_up() {
        assert_eq!(idle_minutes(0), 0);
        assert_eq!(idle_minutes(1), 1);
        assert_eq!(idle_minutes(60_000), 1);
        assert_eq!(idle_minutes(61_000), 2);
    }

    fn probe_error() -> Result<bool, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::IoError,
            message: "probe failed".into(),
            details: BTreeMap::new(),
        })
    }

    #[test]
    fn probe_error_is_unknown_not_dead() {
        assert_eq!(
            classify_liveness(probe_error(), Ok(false)),
            TreeLiveness::Unknown
        );
        assert_eq!(
            classify_liveness(probe_error(), Ok(true)),
            TreeLiveness::Unknown
        );
        assert_eq!(
            classify_liveness(probe_error(), probe_error()),
            TreeLiveness::Unknown
        );
    }

    #[test]
    fn snapshot_member_identity_matches_within_window() {
        assert!(member_identity_verified(Some(10_000), Some(10_000)));
        assert!(member_identity_verified(Some(10_000), Some(11_500)));
        assert!(member_identity_verified(Some(10_000), Some(12_000)));
    }

    #[test]
    fn snapshot_member_identity_rejects_recycled_and_unknown() {
        assert!(!member_identity_verified(Some(10_000), Some(12_001)));
        assert!(!member_identity_verified(Some(10_000), Some(99_000)));
        assert!(!member_identity_verified(Some(10_000), None));
        assert!(!member_identity_verified(None, Some(10_000)));
        assert!(!member_identity_verified(None, None));
    }

    #[test]
    fn confirmed_probe_maps_to_gone_or_alive() {
        assert_eq!(classify_liveness(Ok(false), Ok(false)), TreeLiveness::Gone);
        assert_eq!(classify_liveness(Ok(true), Ok(true)), TreeLiveness::Gone);
        assert_eq!(classify_liveness(Ok(true), Ok(false)), TreeLiveness::Alive);

        assert_eq!(
            classify_liveness(Ok(true), probe_error()),
            TreeLiveness::Alive
        );
    }
}

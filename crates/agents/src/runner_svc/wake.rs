use wefton_state_ports::store::RecordReader;
mod child_reason;
#[cfg(feature = "test-runtime")]
pub use spawn::{
    test_reap_children, test_reconcile_orphan, test_reconcile_uncertain, test_spawn_child,
};
pub(super) use watch::configuration_seen;
use watch::redrive_goeson;
use watch::{COLL_WAKE_PAUSES, NOT_SENT_NOTICE_AFTER, changed_signature, fail_message};
#[cfg(feature = "stall-zero-b")]
mod dispatch;
mod held;
mod review;
mod uncertain;

#[cfg(feature = "stall-zero-b")]
pub(super) use dispatch::close_owned;
#[cfg(feature = "stall-zero-b")]
use dispatch::{pending_obligation, prepare_dispatch, store_quarantine};

use super::*;
mod order;
use std::io::Read as _;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};
use wefton_feature_ports::turn_end::{self, TurnEnd};

const COLL_WAITING: &str = "runner-waiting";
#[cfg(test)]
pub(super) const WAITING_COLLECTION: &str = COLL_WAITING;
use wefton_messages::tasks_messages::route_owner::WAKE_FAILURES as COLL_WAKE_FAILURES;
const COLL_MESSAGES: &str = "messages";
const COLL_AGENTS: &str = "agents";
const COLL_RUNS: &str = "runs";

pub use wefton_policy_rules::policy_limits::DEFAULT_MAX_MESSAGE_FAILURES;
pub const DEFAULT_MAX_STARTS_PER_ROUND: u64 = 20;
const ACTIVITY_WRITE_MS: u64 = 5_000;
const DRAIN_CHUNK: usize = 8_192;

fn body_starts_turn(record: &StoredRecord) -> bool {
    let body = match record.fields.get("body") {
        Some(JsonValue::Object(body)) => body.clone(),
        _ => BTreeMap::new(),
    };
    wefton_feature_ports::notice_policy::starts_turn(&body)
}

#[derive(Debug, Clone)]
pub struct WakeConfig {
    pub exe: PathBuf,
    pub cwd: PathBuf,
    pub data_dir: PathBuf,
    pub environment: wefton_contracts::child_env::ChildEnvironment,
    pub actor: String,
    pub max_concurrent: u64,
    /// Turns at once on one runtime, for the runtimes that have a limit.
    pub per_runtime: std::collections::BTreeMap<String, RuntimeLimit>,
    /// No new agent starts while less memory than this is available.
    /// `None`: a tenth of the total, from 512 to 4096 MB; 0: no floor.
    pub memory_floor_mb: Option<u64>,
    pub max_starts_per_round: u64,
    pub turn_timeout_ms: u64,
}

/// How many turns of one runtime may be alive at once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeLimit {
    pub turns: u64,
}

impl RuntimeLimit {
    fn waiting_text(&self, runtime: &str) -> String {
        let (turns, next) = (self.turns, self.turns.saturating_add(1));
        format!(
            "{runtime} is at its limit of {turns} turn(s) at once; raise it with: {raise} / {runtime} 已達同時 {turns} 個回合的上限，可用上述指令調高",
            raise = wefton_foundation::next_command::PrintedCommand::wefton(&[
                "settings",
                "set",
                "runner.perRuntime",
            ])
            .arg(format!("{{\"{runtime}\":{next}}}")),
        )
    }
}

pub type WakeLimits = dyn Fn(&mut WakeConfig) -> Result<(), WeftonError> + Send + Sync;

impl RunnerService {
    pub fn with_max_message_failures(mut self, limit: u64) -> Self {
        self.max_message_failures = limit;
        self
    }

    pub fn with_wake(mut self, wake: WakeConfig) -> Self {
        self.wake = Some(wake);
        self
    }

    pub fn with_wake_limits(mut self, limits: Arc<WakeLimits>) -> Self {
        self.wake_limits = Some(limits);
        self
    }
}

struct Candidate {
    agent_id: String,
    message_id: String,
    seq: u64,
    from: String,
    runtime: Option<String>,
    #[cfg(feature = "stall-zero-b")]
    obligation: Option<String>,
    #[cfg(feature = "stall-zero-b")]
    dispatch_id: Option<String>,
}

struct ChildDone {
    agent_id: String,
    message_id: String,
    sender: String,
    end: TurnEnd,
    reason: Option<String>,
    /// The project itself stops the turn; no try changes that.
    refused_for_good: bool,
}

static WAKE_IDS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn unique_suffix(now_ms: u64) -> String {
    let n = WAKE_IDS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    format!("{now_ms}-{n}")
}

fn new_blocker_id(now_ms: u64) -> String {
    let n = WAKE_IDS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    format!("msg_{now_ms:016x}{n:016x}")
}

fn text_field(record: &StoredRecord, key: &str) -> Option<String> {
    match record.fields.get(key) {
        Some(JsonValue::String(value)) if !value.is_empty() => Some(value.clone()),
        _ => None,
    }
}

fn u64_field(record: &StoredRecord, key: &str, default: u64) -> u64 {
    match record.fields.get(key) {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => *value,
        Some(JsonValue::Number(JsonNumber::Signed(value))) if *value >= 0 => *value as u64,
        _ => default,
    }
}

fn bool_field(record: &StoredRecord, key: &str) -> bool {
    matches!(record.fields.get(key), Some(JsonValue::Bool(true)))
}

/// A queued or just routed request, including work waiting on other holds.
pub fn is_turn_request(record: &StoredRecord) -> bool {
    actionable_message(record, None, true).is_some()
}

fn pending_delivery(record: &StoredRecord, typed: bool) -> bool {
    let delivery = record.fields.get("delivery_state").and_then(json_str);
    delivery == Some("QUEUED") || (typed && delivery == Some("ROUTED"))
}

// Only a complete scan with no pending deliveries lets us skip the per-seat
// searches. Stop on the first match and keep the normal path at the scan cap.
fn queue_empty(
    store: &dyn wefton_state_ports::store::StorePort,
    typed: bool,
) -> Result<bool, WeftonError> {
    use wefton_state_ports::store::Bounded;
    Ok(matches!(
        store.list_bounded(COLL_MESSAGES, &|row| pending_delivery(row, typed), 0, MESSAGE_SCAN_LIMIT)?,
        Bounded::Complete(rows) if rows.is_empty()
    ))
}

fn actionable_message(
    record: &StoredRecord,
    consuming_id: Option<&str>,
    typed: bool,
) -> Option<Candidate> {
    if !pending_delivery(record, typed) {
        return None;
    }
    let from = text_field(record, "from")?;
    let to = text_field(record, "to")?;
    if from == to {
        return None;
    }
    let kind = text_field(record, "type")?;
    if kind == "HEARTBEAT" {
        return None;
    }
    if !body_starts_turn(record) {
        return None;
    }
    let id = text_field(record, "message_id").or(Some(record.id.clone()))?;
    if consuming_id == Some(id.as_str()) {
        return None;
    }
    Some(Candidate {
        agent_id: to,
        message_id: id,
        seq: u64_field(record, "seq", u64::MAX),
        from,
        runtime: None,
        #[cfg(feature = "stall-zero-b")]
        obligation: None,
        #[cfg(feature = "stall-zero-b")]
        dispatch_id: text_field(record, "dispatch_id"),
    })
}

fn message_dependencies(
    machine: &dyn wefton_state_ports::store::StorePort,
    store: RecordReader<'_>,
    message: &StoredRecord,
) -> Result<wefton_messages::task_lifecycle::DependencyDecision, WeftonError> {
    if let Some(task_id) = text_field(message, "task_id")
        && let Some(task) = store.get("tasks", &task_id)?
    {
        return wefton_messages::task_lifecycle::task_dependency_decision(machine, store, &task);
    }
    Ok(Default::default())
}

pub(super) fn agent_consuming_message(record: &StoredRecord) -> Option<String> {
    match record.fields.get("currentTurn") {
        Some(JsonValue::Object(turn)) => match turn.get("messageId") {
            Some(JsonValue::String(id)) if !id.is_empty() => Some(id.clone()),
            _ => None,
        },
        _ => None,
    }
}

pub(super) fn agent_retired(record: &StoredRecord) -> bool {
    wefton_feature_ports::request::retired(record)
}

/// Whether this seat can take work again once its temporary waits clear.
pub fn seat_can_retry(agent: &StoredRecord, message: &StoredRecord) -> bool {
    let role = agent.fields.get("role").and_then(json_str);
    !agent_retired(agent)
        && !role.is_some_and(wefton_isolation_rules::iso_policy::role_never_runs)
        && (role != Some("reviewer") || child_reason::starts_reviewer_turn(message))
}

pub fn waiting_reason_text(reason: &WaitingReason) -> &'static str {
    match reason {
        WaitingReason::RuntimeNotReady => "runtime_not_ready",
        WaitingReason::SignInRequired => "sign_in_required",
        WaitingReason::RateLimited => "rate_limited",
        WaitingReason::QuotaExhausted => "quota_exhausted",
        WaitingReason::CredentialEnvMissing => "credential_env_missing",
        WaitingReason::AgentPaused => "agent_paused",
        WaitingReason::SpawnFailed => "spawn_failed",
        WaitingReason::BudgetExhausted => "budget_exhausted",
        WaitingReason::LimitGlobal => "limit_global",
        WaitingReason::LimitRuntime => "limit_runtime",
        WaitingReason::LowMemory => "low_memory",
        WaitingReason::LowDisk => "low_disk",
        WaitingReason::NextRound => "next_round",
        WaitingReason::AgentBusy => "agent_busy",
        WaitingReason::AgentRetired => "agent_retired",
        WaitingReason::AgentMissing => "agent_missing",
        WaitingReason::MessageFailed => "message_failed",
        WaitingReason::Held => "held",
        WaitingReason::LeaderIdentityOnly => {
            wefton_isolation_rules::iso_policy::IDENTITY_ONLY_REASON
        }
    }
}

pub fn waiting_reason_human(reason: &WaitingReason) -> &'static str {
    match reason {
        WaitingReason::RuntimeNotReady => "runtime not ready / 執行環境尚未就緒",
        WaitingReason::SignInRequired => "sign-in required / 需要登入",
        WaitingReason::RateLimited => "rate limited / 已達速率限制",
        WaitingReason::QuotaExhausted => "quota exhausted / 配額已用盡",
        WaitingReason::CredentialEnvMissing => "credential environment missing / 缺少憑證環境",
        WaitingReason::AgentPaused => "agent paused / 代理已暫停",
        WaitingReason::SpawnFailed => "spawn failed / 啟動失敗",
        WaitingReason::BudgetExhausted => "budget exhausted / 預算已用盡",
        WaitingReason::LimitGlobal => "global limit reached / 已達全域上限",
        WaitingReason::LimitRuntime => "runtime limit reached / 已達執行環境上限",
        WaitingReason::LowMemory => "waiting for free memory / 等待可用記憶體",
        WaitingReason::LowDisk => "waiting for free disk space / 等待可用磁碟空間",
        WaitingReason::NextRound => "waiting for next round / 等待下一輪",
        WaitingReason::AgentBusy => "agent busy / 代理忙碌中",
        WaitingReason::AgentRetired => "agent retired / 代理已退役",
        WaitingReason::AgentMissing => "agent not found / 找不到代理",
        WaitingReason::MessageFailed => "message failed / 訊息失敗",
        WaitingReason::Held => "held / 暫緩",
        WaitingReason::LeaderIdentityOnly => {
            "waiting for the user's own agent / 等待使用者自己的代理"
        }
    }
}

pub fn parse_waiting_reason(text: &str) -> WaitingReason {
    match text {
        "runtime_not_ready" => WaitingReason::RuntimeNotReady,
        "sign_in_required" => WaitingReason::SignInRequired,
        "rate_limited" => WaitingReason::RateLimited,
        "quota_exhausted" => WaitingReason::QuotaExhausted,
        "credential_env_missing" => WaitingReason::CredentialEnvMissing,
        "agent_paused" => WaitingReason::AgentPaused,
        "spawn_failed" => WaitingReason::SpawnFailed,
        "budget_exhausted" => WaitingReason::BudgetExhausted,
        "limit_global" => WaitingReason::LimitGlobal,
        "limit_runtime" => WaitingReason::LimitRuntime,
        "low_memory" => WaitingReason::LowMemory,
        "low_disk" => WaitingReason::LowDisk,
        "agent_busy" => WaitingReason::AgentBusy,
        "agent_retired" => WaitingReason::AgentRetired,
        "agent_missing" => WaitingReason::AgentMissing,
        "message_failed" => WaitingReason::MessageFailed,
        "held" => WaitingReason::Held,
        reason if reason == wefton_isolation_rules::iso_policy::IDENTITY_ONLY_REASON => {
            WaitingReason::LeaderIdentityOnly
        }
        _ => WaitingReason::NextRound,
    }
}

pub(super) fn load_waiting(runner: &RunnerService, project_id: &str) -> Vec<WaitingAgent> {
    read_waiting_rows(RecordReader::Store(runner._state.store()), project_id).unwrap_or_default()
}

const MESSAGE_SCAN_LIMIT: usize = 100_000;
const MISSING_RECIPIENT_LIMIT: usize = 2_000;

fn message_scan_limit() -> WeftonError {
    WeftonError {
        code: ErrorCode::LimitExceeded,
        message: format!(
            "Runner reached the scan limit of {MESSAGE_SCAN_LIMIT} messages. Run wefton maintenance to archive eligible old messages, then retry. / 執行器最多可掃描 {MESSAGE_SCAN_LIMIT} 則訊息。請執行 wefton maintenance 封存符合條件的舊訊息後重試。"
        ),
        details: Default::default(),
    }
}

/// Derive missing recipients from queued messages each time status is read.
pub(super) fn missing_recipient_waiting(
    runner: &RunnerService,
    project_id: &str,
    actor: &str,
) -> Result<Vec<WaitingAgent>, WeftonError> {
    let store = runner._state.store();
    let wefton_state_ports::store::Bounded::Complete(mut messages) = store.list_bounded(
        COLL_MESSAGES,
        &|row| {
            text_field(row, "project_id").as_deref() == Some(project_id)
                && text_field(row, "delivery_state").as_deref() == Some("QUEUED")
                && text_field(row, "to")
                    .is_some_and(|to| !to.starts_with("human:") && !to.starts_with("system:"))
        },
        MESSAGE_SCAN_LIMIT,
        MESSAGE_SCAN_LIMIT,
    )?
    else {
        return Err(message_scan_limit());
    };
    // Storage order need not be queue order. Give the oldest messages
    // actionable withdrawal commands even when the display is full.
    messages.sort_by_cached_key(|message| u64_field(message, "seq", u64::MAX));
    let mut waiting = Vec::<WaitingAgent>::new();
    // One lookup per recipient in this bounded scan, one withdrawal per message.
    let mut recipients = BTreeMap::new();
    for message in &messages {
        let Some(JsonValue::String(to)) = message.fields.get("to") else {
            continue;
        };
        let present = match recipients.entry(to.as_str()) {
            std::collections::btree_map::Entry::Occupied(entry) => *entry.get(),
            std::collections::btree_map::Entry::Vacant(entry) => {
                *entry.insert(store.get(COLL_AGENTS, to)?.is_some())
            }
        };
        if present {
            continue;
        }
        if waiting.len() == MISSING_RECIPIENT_LIMIT {
            if let Some(error) = waiting.first_mut().and_then(|row| row.error.as_mut()) {
                error.push_str(&format!(
                    " (Showing the oldest {MISSING_RECIPIENT_LIMIT} messages to missing agents, with more remaining. Check status again after withdrawing messages. / 僅顯示收件代理不存在的前 {MISSING_RECIPIENT_LIMIT} 則訊息，仍有更多。撤回後請再查看狀態。)"
                ));
            }
            break;
        }
        let agent = wefton_contracts::outside_text::OutsideText::new(to).plain_for_person(
            &wefton_foundation::redact::held_value_registry(),
            wefton_contracts::outside_text::PersonStyle::OneLine,
            128,
        );
        let mut row = WaitingAgent {
            until: None,
            agent_id: agent,
            runtime: None,
            oldest_seq: u64_field(message, "seq", u64::MAX),
            reason: WaitingReason::AgentMissing,
            error: None,
            refused_ms: 0,
        };
        if message.id.is_empty()
            || message.id.len() > 128
            || message.id.chars().any(char::is_control)
        {
            row.error = Some(format!(
                "Queued message #{} has an invalid identifier / 佇列中的第 {} 號訊息識別碼無效",
                row.oldest_seq, row.oldest_seq,
            ));
            waiting.push(row);
            continue;
        }
        let sender = text_field(message, "from").unwrap_or_default();
        let who = if actor.starts_with("human:") || actor == format!("agent:{sender}") {
            actor
        } else {
            "human:<name>"
        };
        let mut words = vec![
            "message".into(),
            "withdraw".into(),
            message.id.clone(),
            "--actor".into(),
            who.into(),
        ];
        if let Ok(root) = runner._state.filesystem().bound_data_root()
            && let Some(path) = root.to_str()
        {
            words.extend(["--data-dir".into(), path.into()]);
        }
        let command = wefton_foundation::next_command::command(&words);
        row.error = Some(format!(
            "message {} has no recipient; a human can withdraw it: {command} / 訊息 {} 找不到收件代理；使用者可用上述命令撤回",
            message.id, message.id
        ));
        waiting.push(row);
    }
    Ok(waiting)
}

pub(super) fn sign_in_waiting(
    runner: &RunnerService,
    project_id: &str,
    holds: &[RunnerHold],
) -> Result<Vec<WaitingAgent>, WeftonError> {
    let store = runner._state.store();
    let catalog = super::HoldCatalog::new();
    let mut waiting = BTreeMap::<String, WaitingAgent>::new();
    for message in store.list(COLL_MESSAGES, &|row| {
        text_field(row, "project_id").as_deref() == Some(project_id)
    })? {
        let Some(candidate) = actionable_message(&message, None, runner.typed_liveness) else {
            continue;
        };
        if !message_dependencies(
            runner._state.machine_store(),
            RecordReader::Store(store),
            &message,
        )?
        .can_start()
        {
            continue;
        }
        let Some(agent) = store.get(COLL_AGENTS, &candidate.agent_id)? else {
            continue;
        };
        if agent_retired(&agent) || text_field(&agent, "projectId").as_deref() != Some(project_id) {
            continue;
        }
        let Some(runtime) = text_field(&agent, "runtimePluginId") else {
            continue;
        };
        let Some(command) = wefton_contracts::runtime_list::aliases::login_command(&runtime) else {
            continue;
        };
        if super::seat_hold(runner, project_id, &agent, holds, &catalog)?
            .is_none_or(|hold| hold.class != "auth")
        {
            continue;
        }
        let entry = WaitingAgent {
            until: None,
            agent_id: candidate.agent_id.clone(),
            runtime: Some(runtime),
            oldest_seq: candidate.seq,
            reason: WaitingReason::SignInRequired,
            error: Some(format!("Sign in with: {command}")),
            refused_ms: 0,
        };
        if waiting
            .get(&entry.agent_id)
            .is_none_or(|old| entry.oldest_seq < old.oldest_seq)
        {
            waiting.insert(entry.agent_id.clone(), entry);
        }
    }
    Ok(waiting.into_values().collect())
}

/// True when a QUEUED message waits for an agent that could still serve it,
/// using the same turn-start test as the wake scan. Retired agents can never
/// serve, paused agents resume through a fresh start, and messages to
/// unknown agents have no owner, so none of those count: otherwise the
/// runner would stay resident forever on work it can never serve. Holds and
/// busy states still leave waiting rows behind, so they stay counted through
/// the waiting-row check.
pub(super) fn has_servable_queued_work(
    runner: &RunnerService,
    store: RecordReader<'_>,
    project_id: &str,
) -> Result<bool, WeftonError> {
    let agents = store.list(COLL_AGENTS, &|record| {
        text_field(record, "projectId").as_deref() == Some(project_id)
    })?;
    #[cfg(feature = "stall-zero-b")]
    let window = wefton_state_ports::effects::AdmissionWindow::read(runner._state.root_store())?;
    #[cfg(feature = "stall-zero-b")]
    let obligations = if runner.typed_liveness {
        store.list(wefton_state_ports::stall_zero::WAKE_OBLIGATIONS, &|_| true)?
    } else {
        Vec::new()
    };
    // Read only if a seat could serve work. The final handover still uses
    // its transaction's reader for all checks.
    let empty = std::cell::LazyCell::new(|| match store {
        RecordReader::Store(db) if agents.len() > 1 => queue_empty(db, runner.typed_liveness),
        _ => Ok(false),
    });
    for agent in &agents {
        if agent_retired(agent) || bool_field(agent, "paused") {
            continue;
        }
        if text_field(agent, "role")
            .is_some_and(|role| wefton_isolation_rules::iso_policy::role_never_runs(&role))
        {
            continue;
        }
        let consuming = agent_consuming_message(agent);
        let reviewer_seat = text_field(agent, "role").as_deref() == Some("reviewer");
        #[cfg(feature = "stall-zero-b")]
        if !obligations.is_empty()
            && pending_obligation(
                store,
                &obligations,
                project_id,
                agent,
                now_ms(runner, project_id)?,
                window,
            )?
            .is_some()
        {
            return Ok(true);
        }
        if (*empty).clone()? {
            continue;
        }
        for message in store.list(COLL_MESSAGES, &|record| {
            text_field(record, "to").as_deref() == Some(agent.id.as_str())
        })? {
            let Some(candidate) =
                actionable_message(&message, consuming.as_deref(), runner.typed_liveness)
            else {
                continue;
            };
            if !message_dependencies(runner._state.machine_store(), store, &message)?.can_start() {
                continue;
            }
            if wefton_state_ports::stall_zero::model_request_hold(agent, &message).is_some()
                || (reviewer_seat && !child_reason::starts_reviewer_turn(&message))
            {
                continue;
            }
            if runner.typed_liveness && !is_bound_for_idle(store, project_id, &candidate)? {
                continue;
            }
            return Ok(true);
        }
    }
    Ok(false)
}

/// One queued-message wait for project-level status, with its stable
/// reason token: `status` shows every wait, so a spawn failure cannot
/// hide behind the identity-only token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentWait {
    pub project_id: String,
    pub agent_id: String,
    pub oldest_seq: u64,
    pub reason: String,
    pub error: Option<String>,
}

/// All waits within one project store, sorted by project, then agent.
pub fn all_waiting(store: &dyn wefton_state_ports::store::StorePort) -> Vec<AgentWait> {
    let Ok(rows) = store.list(COLL_WAITING, &|_| true) else {
        return Vec::new();
    };
    let mut waits: Vec<AgentWait> = rows
        .iter()
        .map(|record| AgentWait {
            project_id: text_field(record, "project_id").unwrap_or_default(),
            agent_id: text_field(record, "agent_id").unwrap_or_default(),
            oldest_seq: u64_field(record, "oldest_seq", 0),
            reason: text_field(record, "reason").unwrap_or_default(),
            error: text_field(record, "error"),
        })
        .collect();
    waits.sort_by(|a, b| {
        a.project_id
            .cmp(&b.project_id)
            .then(a.agent_id.cmp(&b.agent_id))
    });
    waits
}

fn is_bound_for_idle(
    store: RecordReader<'_>,
    project: &str,
    candidate: &Candidate,
) -> Result<bool, WeftonError> {
    #[cfg(feature = "stall-zero-b")]
    return Ok(candidate.dispatch_id.is_none()
        || dispatch::bound_queue_row(store, project, candidate)?.is_some());
    #[cfg(not(feature = "stall-zero-b"))]
    {
        let _ = (store, project, candidate);
        Ok(true)
    }
}

/// One queued-message wait for the user's own agent, for project-level
/// status: every waiting row whose reason is the shared identity-only token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentityOnlyWait {
    pub project_id: String,
    pub agent_id: String,
    pub oldest_seq: u64,
    pub error: Option<String>,
}

/// All identity-only waits within one project store, sorted by project, then agent.
pub fn identity_only_waiting(
    store: &dyn wefton_state_ports::store::StorePort,
) -> Vec<IdentityOnlyWait> {
    let token = wefton_isolation_rules::iso_policy::IDENTITY_ONLY_REASON;
    all_waiting(store)
        .into_iter()
        .filter(|wait| wait.reason == token)
        .map(|wait| IdentityOnlyWait {
            project_id: wait.project_id,
            agent_id: wait.agent_id,
            oldest_seq: wait.oldest_seq,
            error: wait.error,
        })
        .collect()
}

/// The agents of a project whose work the runner held back for quota in its
/// last round, on one runtime.
pub fn held_for_quota(
    store: &dyn wefton_state_ports::store::StorePort,
    project_id: &str,
    runtime: &str,
) -> Vec<String> {
    read_waiting_rows(RecordReader::Store(store), project_id)
        .unwrap_or_default()
        .into_iter()
        .filter(|row| {
            matches!(row.reason, WaitingReason::QuotaExhausted)
                && row.runtime.as_deref() == Some(runtime)
        })
        .map(|row| row.agent_id)
        .collect()
}

pub(super) fn read_waiting_rows(
    store: RecordReader<'_>,
    project_id: &str,
) -> Result<Vec<WaitingAgent>, WeftonError> {
    let rows = store.list(COLL_WAITING, &|record| {
        text_field(record, "project_id").as_deref() == Some(project_id)
    })?;
    Ok(waiting_rows(&rows))
}

fn waiting_rows(rows: &[StoredRecord]) -> Vec<WaitingAgent> {
    let mut waiting: Vec<WaitingAgent> = rows
        .iter()
        .map(|record| {
            let until_ms = u64_field(record, "until_ms", 0);
            WaitingAgent {
                until: if until_ms == 0 {
                    None
                } else {
                    Some(ms_to_system_time(until_ms))
                },
                agent_id: text_field(record, "agent_id").unwrap_or_default(),
                runtime: text_field(record, "runtime"),
                oldest_seq: u64_field(record, "oldest_seq", 0),
                reason: parse_waiting_reason(
                    text_field(record, "reason")
                        .as_deref()
                        .unwrap_or("next_round"),
                ),
                error: text_field(record, "error"),
                refused_ms: u64_field(record, "refused_ms", 0),
            }
        })
        .collect();
    waiting.sort_by(|a, b| a.agent_id.cmp(&b.agent_id));
    waiting
}

fn write_waiting_rows(
    store: &dyn wefton_state_ports::store::StorePort,
    project_id: &str,
    rows: &[WaitingAgent],
    previous: &[StoredRecord],
) -> Result<(), WeftonError> {
    let mut ordered: Vec<_> = rows.iter().collect();
    ordered.sort_by_key(|row| {
        previous
            .iter()
            .any(|old| old.id == format!("{project_id}:{}", row.agent_id))
    });
    for row in ordered {
        let mut fields = BTreeMap::from([
            (
                "project_id".to_string(),
                JsonValue::String(project_id.to_string()),
            ),
            (
                "agent_id".to_string(),
                JsonValue::String(row.agent_id.clone()),
            ),
            (
                "oldest_seq".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(row.oldest_seq)),
            ),
            (
                "reason".to_string(),
                JsonValue::String(waiting_reason_text(&row.reason).to_string()),
            ),
        ]);
        if let Some(runtime) = &row.runtime {
            fields.insert("runtime".into(), JsonValue::String(runtime.clone()));
        }
        if let Some(error) = &row.error {
            fields.insert("error".into(), JsonValue::String(error.clone()));
        }
        if row.refused_ms > 0 {
            fields.insert(
                "refused_ms".into(),
                JsonValue::Number(JsonNumber::Unsigned(row.refused_ms)),
            );
        }
        if let Some(until) = row.until {
            let ms = until
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis())
                .ok()
                .and_then(|ms| u64::try_from(ms).ok())
                .unwrap_or(0);
            if ms > 0 {
                fields.insert(
                    "until_ms".into(),
                    JsonValue::Number(JsonNumber::Unsigned(ms)),
                );
            }
        }
        let id = format!("{project_id}:{}", row.agent_id);
        let result = match previous.iter().find(|old| old.id == id) {
            Some(old) => store
                .update(COLL_WAITING, &id, Some(old.version), &mut |record| {
                    record.fields.clone_from(&fields);
                    Ok(Some(record.clone()))
                })
                .map(|_| ()),
            None => store
                .insert(
                    COLL_WAITING,
                    &wefton_state_ports::store::InsertRecord { id, fields },
                )
                .map(|_| ()),
        };
        match result {
            Ok(_) => {}
            Err(error) if error.code == ErrorCode::Conflict => {}
            Err(error) => return Err(error),
        }
    }
    for stale in previous.iter().filter(|old| {
        !rows
            .iter()
            .any(|row| old.id == format!("{project_id}:{}", row.agent_id))
    }) {
        match store.delete(COLL_WAITING, &stale.id, Some(stale.version)) {
            Ok(_) => {}
            Err(error) if matches!(error.code, ErrorCode::Conflict | ErrorCode::NotFound) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn probe_reads_dead(probe: Result<bool, WeftonError>) -> bool {
    matches!(probe, Ok(false))
}

/// Whether a `runner-running` row's turn process is gone: the pid reads
/// dead or a zombie, or it now names another process. A row kept for an
/// unfinished typed dispatch is never dead here.
pub(super) fn turn_row_dead(
    runner: &RunnerService,
    row: &StoredRecord,
) -> Result<bool, WeftonError> {
    let pid = field_pid(row, "pid").unwrap_or(0);
    let started = field_u64(row, "process_started_at");
    let probed_dead = probe_reads_dead(runner._probe.is_pid_alive(pid))
        || matches!(runner._process.process_zombie(pid), Ok(true));
    let dead = probed_dead
        || match super::daemon::process_identity_status(runner, pid, started)? {
            ProcessIdentity::Dead => true,
            ProcessIdentity::Mismatch => {
                !runner.typed_liveness || text_field(row, "tree_id").is_some()
            }
            _ => false,
        };
    #[cfg(feature = "stall-zero-b")]
    if dead && runner.typed_liveness && super::watchdog::unfinished_run(runner._state.store(), row)?
    {
        return Ok(false);
    }
    Ok(dead)
}

pub(super) fn reap_children(
    runner: &RunnerService,
    project_id: &str,
) -> Result<Vec<StoredRecord>, WeftonError> {
    let store = runner._state.store();
    // A starting row at reap time is orphaned: its starter died mid-start
    // (a live start completes within its round, and the drop never
    // deletes these rows). It settles like a lost turn of a dropped
    // task: the row goes, nothing starts again. An uncertain row is
    // owned by reconciliation instead (its token survives with the
    // reservation): recovery leaves it alone. So is a row with a token
    // but no mark: its maker died between writing the token and marking
    // the row, and only reconciliation may prove the child absent.
    for row in store.list(COLL_STARTING, &|record| {
        field_str(record, "project_id").as_deref() == Some(project_id)
    })? {
        if text_field(&row, "state").as_deref() == Some("uncertain")
            || text_field(&row, "token").is_some_and(|token| !token.is_empty())
            || uncertain::reservation_has_token(store, project_id, &row)?
        {
            continue;
        }
        match super::interrupted::settle_abandoned_start(runner, &row) {
            Ok(_) => {}
            // Changed under us: next round.
            Err(error) if error.code == ErrorCode::Conflict => {}
            Err(error) => return Err(error),
        }
    }
    let rows = store.list(COLL_RUNNING, &|record| {
        field_str(record, "project_id").as_deref() == Some(project_id)
    })?;
    let mut live = Vec::new();
    for row in rows {
        if turn_row_dead(runner, &row)? {
            // A dead turn's work is settled, not just hidden: its message
            // returns to QUEUED unless its reply is recorded.
            match super::interrupted::settle_interrupted_turn(runner, &row) {
                Ok(_) => {}
                // Output of the exiting child updated the row: next round.
                Err(error) if error.code == ErrorCode::Conflict => live.push(row),
                Err(error) => return Err(error),
            }
        } else {
            live.push(row);
        }
    }
    Ok(live)
}

fn oldest_candidate(
    machine: &dyn wefton_state_ports::store::StorePort,
    store: &dyn wefton_state_ports::store::StorePort,
    project_id: &str,
    agent: &StoredRecord,
    typed_liveness: bool,
) -> Result<Option<Candidate>, WeftonError> {
    let consuming = agent_consuming_message(agent);
    let reviewer_seat = text_field(agent, "role").as_deref() == Some("reviewer");
    let mut oldest: Option<Candidate> = None;
    let mut held: Option<Candidate> = None;
    const BATCH: usize = 2_000;
    let queued = |record: &StoredRecord| {
        record.fields.get("to").and_then(json_str) == Some(agent.id.as_str())
            && pending_delivery(record, typed_liveness)
    };
    let mut consider = |message: &StoredRecord| -> Result<(), WeftonError> {
        let Some(found) = actionable_message(message, consuming.as_deref(), typed_liveness) else {
            return Ok(());
        };
        if !message_dependencies(machine, RecordReader::Store(store), message)?.can_start() {
            return Ok(());
        }
        if reviewer_seat && !child_reason::starts_reviewer_turn(message) {
            return Ok(());
        }
        #[cfg(feature = "stall-zero-b")]
        if typed_liveness
            && found.dispatch_id.is_some()
            && dispatch::bound_queue_row(RecordReader::Store(store), project_id, &found)?.is_none()
        {
            return Ok(());
        }
        if reviewer_seat
            && matches!(
                review::bound(store, project_id, &found)?,
                review::Run::Refused | review::Run::Settled
            )
        {
            return Ok(());
        }
        let choice = if wefton_state_ports::stall_zero::model_request_hold(agent, message).is_some()
        {
            &mut held
        } else {
            &mut oldest
        };
        if choice.as_ref().is_none_or(|best| found.seq < best.seq) {
            *choice = Some(found);
        }
        Ok(())
    };
    use wefton_state_ports::store::Bounded;
    match store.list_bounded(COLL_MESSAGES, &queued, BATCH, MESSAGE_SCAN_LIMIT)? {
        Bounded::Complete(messages) => {
            messages.iter().try_for_each(consider)?;
            return Ok(oldest.or(held));
        }
        Bounded::Exceeded { matches_seen, .. } if matches_seen > BATCH => {
            // A deep queue can still be drained. Compare sequence numbers
            // across pages since storage ids are not in delivery order.
            let mut after = String::new();
            for _ in 0..MESSAGE_SCAN_LIMIT / BATCH {
                let page = store.list_page(COLL_MESSAGES, &after, BATCH)?;
                page.iter()
                    .filter(|row| queued(row))
                    .try_for_each(&mut consider)?;
                if page.len() < BATCH {
                    return Ok(oldest.or(held));
                }
                after.clone_from(&page[BATCH - 1].id);
            }
        }
        Bounded::Exceeded { .. } => {}
    }
    Err(message_scan_limit())
}

fn notify_identity_only_waiting(
    _runner: &RunnerService,
    _project_id: &str,
    _actor: &str,
    _candidate: &Candidate,
) -> Result<(), WeftonError> {
    // Leader-addressed messages are read from the messages themselves by
    // `wait` and `inbox`; the runner writes no placeholder for them.
    Ok(())
}

pub(super) fn missing_folder(
    runner: &RunnerService,
    project: &str,
) -> Result<Option<String>, WeftonError> {
    Ok(
        wefton_messages::request::project_registration(runner._state.root_store(), project)?
            .and_then(|row| text_field(&row, "repo"))
            .filter(|path| !path.is_empty() && !std::path::Path::new(path).is_dir())
            .map(|path| format!("project folder {path} is missing")),
    )
}

// A session started by hand may have a run reservation (ask, review)
// or just an active route. Recovery has already settled abandoned routes.
// Scan each collection once per project, including when many seats are idle.
fn foreground_seats(
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
) -> Result<std::collections::BTreeSet<String>, WeftonError> {
    use wefton_feature_ports::required_checks::string;
    use wefton_messages::tasks_messages::route_owner::{ROUTE_TURN, owns_active_route};
    use wefton_state_ports::store::Bounded;
    let mut seats = std::collections::BTreeSet::new();
    for collection in [COLL_RUNS, "message-route-runs"] {
        let Bounded::Complete(rows) = store.list_bounded(
            collection,
            &|row| {
                let status = string(&row.fields, "status");
                if collection == COLL_RUNS {
                    string(&row.fields, "projectId") == Some(project)
                        && matches!(status, Some("running" | "starting"))
                } else {
                    status == Some("running")
                }
            },
            4_096,
            100_000,
        )?
        else {
            return Err(err(
                ErrorCode::LimitExceeded,
                "Runner turn scan reached its limit / 執行器回合掃描達到上限",
                BTreeMap::new(),
            ));
        };
        for row in rows {
            if collection == COLL_RUNS {
                if let Some(agent) = text_field(&row, "agentId") {
                    seats.insert(agent);
                }
            } else if let Some(id) = string(&row.fields, "message_id")
                && let Some(run) = string(&row.fields, "run_id")
                && let Some(message) = store.get(COLL_MESSAGES, id)?
                && string(&message.fields, "project_id") == Some(project)
                && string(&message.fields, ROUTE_TURN) == Some(row.id.as_str())
                && owns_active_route(&message, run)
                && let Some(agent) = text_field(&message, "to")
            {
                seats.insert(agent);
            }
        }
    }
    Ok(seats)
}

pub(super) fn wake_round(
    runner: &RunnerService,
    project_id: &str,
    wait_children: bool,
) -> Result<(), WeftonError> {
    let Some(mut wake) = runner.wake.clone() else {
        return Ok(());
    };
    if let Some(limits) = &runner.wake_limits {
        limits(&mut wake)?;
    }
    let store = runner._state.store();
    let mut first_error: Option<WeftonError> = None;
    held::withdraw_dead(runner, project_id)?;
    let waits = settle_stored_failures(runner, project_id, &wake, &mut first_error)?;
    let live = reap_children(runner, project_id)?;
    if missing_folder(runner, project_id)?.is_some() {
        return first_error.map_or(Ok(()), Err);
    }
    // Keep reaping existing turns. Leave the queued work untouched until
    // a later round sees the operator's resume on the machine store.
    if wefton_state_ports::effects::current(runner._state.root_store())?.is_some() {
        return Ok(());
    }
    let mut live_agents: std::collections::BTreeSet<String> = live
        .iter()
        .filter_map(|row| field_str(row, "agent_id"))
        .collect();
    let holds = match &runner.holds {
        Some(holds) => holds(runner._clock.now())?,
        None => Vec::new(),
    };
    let agents = store.list(COLL_AGENTS, &|record| {
        text_field(record, "projectId").as_deref() == Some(project_id)
    })?;
    #[cfg(feature = "stall-zero-b")]
    let window = wefton_state_ports::effects::AdmissionWindow::read(runner._state.root_store())?;
    #[cfg(feature = "stall-zero-b")]
    let obligations = if runner.typed_liveness {
        store.list(wefton_state_ports::stall_zero::WAKE_OBLIGATIONS, &|_| true)?
    } else {
        Vec::new()
    };
    let mut candidates: Vec<(Candidate, StoredRecord)> = Vec::new();
    let mut passed_over: Vec<WaitingAgent> = Vec::new();
    // Model reconciliation can change work during this loop. Keep the
    // original reads in that case. A dispatch obligation needs no message.
    let scan_messages = !agents.is_empty()
        && (agents.iter().any(|agent| {
            agent
                .fields
                .contains_key(wefton_state_ports::stall_zero::MODEL_RETIREMENT_HOLD)
        }) || !queue_empty(store, runner.typed_liveness)?);
    for agent in &agents {
        // Identity-only roles (the user's own agent) are never launched; the
        // same rule function that refuses the launch decides here too. No
        // launch is possible, so every actionable message is listed: each
        // gets its own waiting notice below instead of only the oldest.
        let identity_only = text_field(agent, "role")
            .is_some_and(|role| wefton_isolation_rules::iso_policy::role_never_runs(&role));
        let mut oldest = if identity_only || !scan_messages {
            None
        } else {
            oldest_candidate(
                runner._state.machine_store(),
                store,
                project_id,
                agent,
                runner.typed_liveness,
            )?
        };
        let refreshed;
        let agent = if !agent_retired(agent)
            && agent
                .fields
                .contains_key(wefton_state_ports::stall_zero::MODEL_RETIREMENT_HOLD)
            && !oldest
                .as_ref()
                .map(|candidate| store.get(COLL_MESSAGES, &candidate.message_id))
                .transpose()?
                .flatten()
                .is_some_and(|message| {
                    wefton_state_ports::stall_zero::ModelFlags::message_names_choice(
                        &message.fields,
                    )
                }) {
            runner
                ._sessions
                .reconcile_seat_model(project_id, &agent.id, None)?;
            refreshed = store.get(COLL_AGENTS, &agent.id)?;
            let Some(current) = &refreshed else { continue };
            if !identity_only
                && !current
                    .fields
                    .contains_key(wefton_state_ports::stall_zero::MODEL_RETIREMENT_HOLD)
            {
                oldest = oldest_candidate(
                    runner._state.machine_store(),
                    store,
                    project_id,
                    current,
                    runner.typed_liveness,
                )?;
            }
            current
        } else {
            agent
        };
        if identity_only && scan_messages {
            let consuming = agent_consuming_message(agent);
            let reviewer_seat = text_field(agent, "role").as_deref() == Some("reviewer");
            for message in store.list(COLL_MESSAGES, &|record| {
                text_field(record, "to").as_deref() == Some(agent.id.as_str())
            })? {
                let Some(found) =
                    actionable_message(&message, consuming.as_deref(), runner.typed_liveness)
                else {
                    continue;
                };
                if !message_dependencies(
                    runner._state.machine_store(),
                    RecordReader::Store(store),
                    &message,
                )?
                .can_start()
                {
                    continue;
                }
                if reviewer_seat && !child_reason::starts_reviewer_turn(&message) {
                    continue;
                }
                #[cfg(feature = "stall-zero-b")]
                if runner.typed_liveness
                    && found.dispatch_id.is_some()
                    && dispatch::bound_queue_row(RecordReader::Store(store), project_id, &found)?
                        .is_none()
                {
                    continue;
                }
                candidates.push((found, agent.clone()));
            }
        }
        #[cfg(feature = "stall-zero-b")]
        if !obligations.is_empty()
            && let Some(obligation) = pending_obligation(
                RecordReader::Store(store),
                &obligations,
                project_id,
                agent,
                now_ms(runner, project_id)?,
                window,
            )?
        {
            oldest = Some(obligation);
        }
        if scan_messages
            && !identity_only
            && !agent_retired(agent)
            && let Some(row) = held::held(
                store,
                project_id,
                agent,
                runner.typed_liveness,
                live_agents.contains(&agent.id),
            )?
        {
            passed_over.push(row);
        }
        if let Some(found) = oldest {
            candidates.push((found, agent.clone()));
        }
    }
    // Take the snapshot before starting watchers. Their newer refusals must survive this round.
    let previous = store.list(COLL_WAITING, &|row| {
        text_field(row, "project_id").as_deref() == Some(project_id)
    })?;
    let could_not_start: BTreeMap<String, WaitingAgent> = waiting_rows(&previous)
        .into_iter()
        .filter(|row| matches!(row.reason, WaitingReason::SpawnFailed))
        .map(|row| (row.agent_id.clone(), row))
        .collect();
    let mut order = order::StartOrder::load(runner, project_id, &candidates, &could_not_start)?;
    // A free seat can acquire ordinary work after a sample was assigned.
    // Start delivery work first and keep optional requests off the wait board.
    let mut sampled = std::collections::BTreeSet::new();
    for (candidate, agent) in &candidates {
        if text_field(agent, "role").as_deref() == Some("reviewer")
            && let Some(message) = store.get(COLL_MESSAGES, &candidate.message_id)?
            && !wefton_feature_ports::task_wait::delivery_message(store, &message)?
        {
            sampled.insert((candidate.agent_id.clone(), candidate.seq));
        }
    }
    candidates.sort_by_key(|(candidate, _)| {
        (
            sampled.contains(&(candidate.agent_id.clone(), candidate.seq)),
            order.priority(&candidate.agent_id),
            candidate.seq,
            candidate.agent_id.clone(),
        )
    });
    let max_concurrent = wake.max_concurrent.max(1);
    let max_starts = wake.max_starts_per_round;
    let mut started = 0u64;
    let mut waiting: Vec<WaitingAgent> = Vec::new();
    let mut done: Vec<std::sync::mpsc::Receiver<()>> = Vec::new();
    let mut reserved = std::collections::BTreeSet::new();
    for row in uncertain::rows(store, project_id)? {
        let candidate = uncertain::candidate(&row);
        if live_agents.contains(&candidate.agent_id) {
            continue;
        }
        #[cfg(feature = "stall-zero-b")]
        if runner.typed_liveness
            && store
                .get(super::watchdog::QUARANTINE, &candidate.agent_id)?
                .is_some()
        {
            continue;
        }
        let resolution = match uncertain::resolve(runner, &wake, project_id, &row) {
            Ok(resolution) => resolution,
            Err(error) => {
                first_error.get_or_insert(error);
                uncertain::Resolution::Hold
            }
        };
        match resolution {
            uncertain::Resolution::Absent => {}
            uncertain::Resolution::Hold => {
                reserved.insert(candidate.agent_id);
            }
            uncertain::Resolution::Adopted(handle) => {
                let run_id = text_field(&row, "run_id").unwrap_or_default();
                let start = u64_field(&row, "started_ms", 0);
                let (running, rx, skip) = match watch_started(
                    runner,
                    project_id,
                    &candidate,
                    run_id,
                    start,
                    *handle,
                    &wake.data_dir,
                ) {
                    Ok(watched) => watched,
                    Err(error) => {
                        first_error.get_or_insert(error);
                        reserved.insert(candidate.agent_id.clone());
                        continue;
                    }
                };
                if running {
                    uncertain::remove(store, &row.id)?;
                    started += 1;
                    live_agents.insert(candidate.agent_id.clone());
                } else {
                    reserved.insert(candidate.agent_id.clone());
                }
                if let Some(row) = skip {
                    waiting.push(row);
                }
                if let Some(rx) = rx
                    && wait_children
                {
                    done.push(rx);
                }
            }
        }
    }
    // A marked starting row whose reservation is gone (a crash between
    // the old order's two deletions): its token still proves the child
    // absent, and only then does the row go. Anything else holds the
    // seat like a reservation does.
    let starting = store.list(COLL_STARTING, &|row| {
        field_str(row, "project_id").as_deref() == Some(project_id)
    })?;
    for row in starting {
        if !text_field(&row, "token").is_some_and(|token| !token.is_empty()) {
            continue;
        }
        let agent = text_field(&row, "agent_id").unwrap_or_default();
        if agent.is_empty() || live_agents.contains(&agent) {
            continue;
        }
        let cleaned = match uncertain::resolve_orphan(runner, project_id, &row) {
            Ok(cleaned) => cleaned,
            Err(error) => {
                first_error.get_or_insert(error);
                false
            }
        };
        if !cleaned {
            reserved.insert(agent);
        }
    }
    // A reservation and its starting row hold one place together. An
    // adopted child is already included in `started` for this round.
    let mut running = live.len() as u64 + reserved.len() as u64;
    if !candidates.is_empty() {
        for agent in foreground_seats(store, project_id)? {
            if !reserved.contains(&agent) && live_agents.insert(agent) {
                running += 1;
            }
        }
    }
    // Check runtime capacity when there is a candidate to start. Alive
    // turns include ones started by hand and reservations from this round.
    let mut on_runtime: BTreeMap<String, u64> = BTreeMap::new();
    if !candidates.is_empty() && !wake.per_runtime.is_empty() {
        for agent in &agents {
            let Some(runtime) = text_field(agent, "runtimePluginId")
                .filter(|runtime| wake.per_runtime.contains_key(runtime))
            else {
                continue;
            };
            let never_launched = text_field(agent, "role")
                .is_some_and(|role| wefton_isolation_rules::iso_policy::role_never_runs(&role));
            let alive = live_agents.contains(&agent.id)
                || reserved.contains(&agent.id)
                || (!never_launched
                    && (agent_consuming_message(agent).is_some()
                        || wefton_feature_ports::agents::seat_activity(
                            store, project_id, &agent.id,
                        )?
                        .is_some()));
            if alive {
                *on_runtime.entry(runtime).or_default() += 1;
            }
        }
    }
    let catalog = super::HoldCatalog::new();
    for (mut candidate, agent) in candidates {
        let agent_id = agent.id.clone();
        candidate.runtime = text_field(&agent, "runtimePluginId");
        let skip = |reason: WaitingReason, error: Option<String>| WaitingAgent {
            until: None,
            agent_id: agent_id.clone(),
            runtime: candidate.runtime.clone(),
            oldest_seq: candidate.seq,
            reason,
            error,
            refused_ms: 0,
        };
        // Identity-only roles (the user's own agent) are never launched, so a
        // queued message for one is never a wake candidate. The decision goes
        // through the same rule function that refuses the launch, never a
        // second role-name list. Typed-liveness prompt obligations still flow:
        // they carry no user message and the stall-zero suite pins them.
        #[cfg(feature = "stall-zero-b")]
        let obligation_wake = candidate.obligation.is_some();
        #[cfg(not(feature = "stall-zero-b"))]
        let obligation_wake = false;
        if !obligation_wake
            && text_field(&agent, "role")
                .is_some_and(|role| wefton_isolation_rules::iso_policy::role_never_runs(&role))
        {
            // An older runner recorded a wake failure for this message before
            // the skip existed; the refusal was never a real failure, so an
            // upgraded project drops the stale record instead of showing it.
            if let Ok(Some(record)) = store.get(COLL_WAKE_FAILURES, &candidate.message_id) {
                let _ = store.delete(
                    COLL_WAKE_FAILURES,
                    &candidate.message_id,
                    Some(record.version),
                );
            }
            // Leader-addressed messages are not waiting work: `wait` and
            // `inbox` show the message itself, so no notice and no waiting
            // row is written for them.
            let _ = notify_identity_only_waiting(runner, project_id, &wake.actor, &candidate);
            continue;
        }
        #[cfg(feature = "stall-zero-b")]
        if runner.typed_liveness && store.get(super::watchdog::QUARANTINE, &agent_id)?.is_some() {
            waiting.push(skip(
                WaitingReason::SpawnFailed,
                Some("process ownership quarantined".into()),
            ));
            continue;
        }
        if runner.launches_paused {
            waiting.push(skip(
                WaitingReason::AgentPaused,
                Some("runner started with --paused / 執行器以 --paused 啟動".into()),
            ));
            continue;
        }
        if let Some(message) = store.get(COLL_MESSAGES, &candidate.message_id)?
            && let Some(cause) =
                wefton_state_ports::stall_zero::model_request_hold(&agent, &message)
        {
            waiting.push(skip(WaitingReason::AgentPaused, Some(cause.to_owned())));
            continue;
        }
        if let Some(row) = wefton_feature_ports::request::load(store, &candidate.message_id)?
            && row.state == wefton_contracts::request::State::Held
            && row
                .hold
                .as_ref()
                .is_some_and(|h| h.cause == "sign_in_required")
        {
            let cmd = candidate
                .runtime
                .as_deref()
                .and_then(wefton_contracts::runtime_list::aliases::login_command)
                .unwrap_or("wefton login codex");
            waiting.push(skip(
                WaitingReason::SignInRequired,
                Some(format!("Sign in with: {cmd}")),
            ));
            continue;
        }
        if reserved.contains(&agent_id) {
            waiting.push(skip(WaitingReason::SpawnFailed, Some("spawn ownership uncertain; waiting for reconciliation / 啟動所有權未確認，等待核對".into())));
            continue;
        }
        if agent_retired(&agent) {
            waiting.push(skip(
                WaitingReason::AgentRetired,
                Some("agent retired; queued message needs a live owner / 需要可用的負責人".into()),
            ));
            continue;
        }
        if bool_field(&agent, "paused") {
            waiting.push(skip(
                WaitingReason::AgentPaused,
                Some("agent paused / 代理已暫停".into()),
            ));
            continue;
        }
        if live_agents.contains(&agent_id)
            || agent_consuming_message(&agent).is_some()
            || wefton_feature_ports::agents::seat_activity(store, project_id, &agent_id)?.is_some()
        {
            waiting.push(skip(
                WaitingReason::AgentBusy,
                Some("agent busy with a live turn / 代理正忙於執行中回合".into()),
            ));
            continue;
        }
        if let Some(hold) = super::seat_hold(runner, project_id, &agent, &holds, &catalog)? {
            if hold.class == "auth" {
                let command = wefton_contracts::runtime_list::aliases::login_command(&hold.pool)
                    .unwrap_or("sign in to the runtime");
                waiting.push(skip(
                    WaitingReason::SignInRequired,
                    Some(format!("Sign in with: {command}")),
                ));
                continue;
            }
            let (reason, class) = if hold.class == "rate" {
                (WaitingReason::RateLimited, "rate")
            } else {
                (WaitingReason::QuotaExhausted, "quota")
            };
            waiting.push(WaitingAgent {
                until: hold.next_eligible,
                error: Some(format!(
                    "{class} hold on runtime {} group {} / 運行時間 {} 的 {} 群組保留",
                    hold.pool, hold.quota_group, hold.pool, hold.quota_group
                )),
                ..skip(reason, None)
            });
            continue;
        }
        if let Some(runtime) = &candidate.runtime
            && let Some(limit) = wake.per_runtime.get(runtime)
            && on_runtime.get(runtime).copied().unwrap_or(0) >= limit.turns
        {
            waiting.push(skip(
                WaitingReason::LimitRuntime,
                Some(limit.waiting_text(runtime)),
            ));
            continue;
        }
        if running + started >= max_concurrent {
            waiting.push(skip(
                WaitingReason::LimitGlobal,
                Some(format!(
                    "Limit of {max_concurrent} reached. Starts automatically when a turn ends. / 已達 {max_concurrent} 個回合上限，有空位時自動啟動。 Change limit / 調整上限 {}",
                    wefton_foundation::next_command::PrintedCommand::wefton(&["settings", "set", "runner.maxConcurrent"])
                        .arg(if max_concurrent < 100 { (max_concurrent + 1).to_string() } else { "default".into() })
                        .flag("project", project_id).flag_raw("actor", "<actor>")
                )),
            ));
            continue;
        }
        if started >= max_starts {
            waiting.push(skip(
                WaitingReason::NextRound,
                Some(
                    "runner at maxStartsPerRound; starts next round / 已達每輪啟動上限，下一輪啟動"
                        .into(),
                ),
            ));
            continue;
        }
        if let Some((until, cause)) = waits.get(&candidate.message_id) {
            waiting.push(WaitingAgent {
                until: UNIX_EPOCH.checked_add(Duration::from_millis(*until)),
                error: Some(cause.clone()),
                ..skip(WaitingReason::SpawnFailed, None)
            });
            continue;
        }
        if let Some(short) = memory_short(runner, wake.memory_floor_mb) {
            waiting.push(skip(WaitingReason::LowMemory, Some(short)));
            continue;
        }
        match disk_read(runner, &wake, project_id) {
            DiskRead::Short(short) => {
                let _ = notify_disk_short(runner, project_id, &wake, &short);
                waiting.push(skip(WaitingReason::LowDisk, Some(short)));
                continue;
            }
            DiskRead::PolicyUnavailable => {
                waiting.push(skip(WaitingReason::NextRound, Some(
                    "Cannot read the project disk limits. The work stays queued while the runner retries. / 無法讀取專案磁碟限制，請檢查專案限制。執行器會重試。".into()
                )));
                continue;
            }
            DiskRead::Healthy | DiskRead::Unknown => {}
        }
        if let Err(error) = order.attempt(runner, project_id, &agent_id) {
            first_error.get_or_insert(error);
            continue;
        }
        let (child_started, rx, spawn_wait) =
            match spawn_child(runner, &wake, project_id, &candidate, !wait_children) {
                Ok(spawned) => spawned,
                Err(error) => {
                    waiting.push(skip(
                        WaitingReason::SpawnFailed,
                        Some(error.message.clone()),
                    ));
                    first_error.get_or_insert(error);
                    continue;
                }
            };
        if child_started {
            started += 1;
            if let Some(runtime) = &candidate.runtime {
                *on_runtime.entry(runtime.clone()).or_default() += 1;
            }
        }
        if let Some(row) = spawn_wait {
            waiting.push(row);
        }
        if let Some(rx) = rx
            && wait_children
        {
            done.push(rx);
        }
    }

    held::add_to(&mut waiting, passed_over);
    waiting.retain(|r| !sampled.contains(&(r.agent_id.clone(), r.oldest_seq)));
    write_waiting_rows(store, project_id, &waiting, &previous)?;
    if wait_children {
        let elapsed = runner._clock.elapsed_origin();
        let budget = Duration::from_millis(wake.turn_timeout_ms.max(1));
        for rx in done {
            let remaining = budget.saturating_sub(elapsed());
            let _ = rx.recv_timeout(remaining);
        }
    }
    first_error.map_or(Ok(()), Err)
}

/// Finish failures an earlier round or process could not finish, and return the
/// messages that wait because their last run could not send anything.
/// A notice about a waiting message goes when the message no longer waits, so
/// the rows do not pile up.
/// A cured condition is told again: when the disk is proven healthy,
/// its escalation row goes, so a later shortage notifies anew. While
/// the disk stays short — or the check cannot say — the row stays and
/// the leader hears it once.
fn forget_cured_disk_short(
    store: &dyn wefton_state_ports::store::StorePort,
    runner: &RunnerService,
    project_id: &str,
    wake: &WakeConfig,
) -> Result<(), WeftonError> {
    if !matches!(disk_read(runner, wake, project_id), DiskRead::Healthy) {
        return Ok(());
    }
    let id = format!("{project_id}:disk-short:{project_id}");
    if let Some(row) = store.get(COLL_ESCALATION, &id)? {
        store.delete(COLL_ESCALATION, &id, Some(row.version))?;
    }
    Ok(())
}

fn forget_answered_notices(
    store: &dyn wefton_state_ports::store::StorePort,
    project_id: &str,
) -> Result<(), WeftonError> {
    let prefix = format!("{project_id}:turn-not-started:");
    for notice in store.list(COLL_ESCALATION, &|row| row.id.starts_with(&prefix))? {
        let Some(id) = text_field(&notice, "messageId") else {
            continue;
        };
        let waits = store.get(COLL_MESSAGES, &id)?.is_some_and(|message| {
            text_field(&message, "delivery_state").as_deref() == Some("QUEUED")
        });
        if !waits {
            store.delete(COLL_ESCALATION, &notice.id, Some(notice.version))?;
            // The wait is over, so a later one starts its own count.
            if let Some(pause) = store.get(COLL_WAKE_PAUSES, &id)? {
                store.delete(COLL_WAKE_PAUSES, &id, Some(pause.version))?;
            }
        }
    }
    Ok(())
}

fn settle_stored_failures(
    runner: &RunnerService,
    project_id: &str,
    wake: &WakeConfig,
    first_error: &mut Option<WeftonError>,
) -> Result<BTreeMap<String, (u64, String)>, WeftonError> {
    let store = runner._state.store();
    let now = now_ms(runner, project_id)?;
    let mut waits = BTreeMap::new();
    let in_project =
        |record: &StoredRecord| text_field(record, "project_id").as_deref() == Some(project_id);
    let mut failures = store.list(COLL_WAKE_FAILURES, &in_project)?;
    // Rows written before they named their project are placed by their message.
    for record in store.list(COLL_WAKE_FAILURES, &|record| {
        text_field(record, "project_id").is_none()
    })? {
        let message = store.get(COLL_MESSAGES, &record.id)?;
        if message.is_some_and(|message| in_project(&message)) {
            failures.push(record);
        }
    }
    // Broken-off turns whose time has come start again by themselves.
    if let Err(error) = redrive_goeson(runner, project_id, now) {
        first_error.get_or_insert(error);
    }
    for record in failures {
        if let Err(error) = fail_message(
            store,
            runner._clock.as_ref(),
            project_id,
            &record.id,
            runner.max_message_failures,
        ) {
            first_error.get_or_insert(error);
        }
    }
    forget_answered_notices(store, project_id)?;
    forget_cured_disk_short(store, runner, project_id, wake)?;
    let pauses = store.list(COLL_WAKE_PAUSES, &in_project)?;
    let now = now_ms(runner, project_id)?;
    for mut record in pauses {
        let tries = u64_field(&record, "tries", 0);
        let cause = text_field(&record, "cause").unwrap_or_default();
        let deadline = u64_field(&record, "retry_after_ms", 0);
        let signature = text_field(&record, "signature");
        let agent = text_field(&record, "agent_id").unwrap_or_default();
        let changed = changed_signature(
            runner._state.as_ref(),
            project_id,
            &agent,
            signature.as_deref(),
        );
        // After a clock rollback even a fresh runner can tell when more
        // than the entire scheduled pause remains. Persist the correction
        // once so the deadline cannot move forward on every round.
        let until = if changed.is_some() {
            now
        } else {
            deadline.min(now.saturating_add(watch::not_sent_pause_ms(&cause, tries)))
        };
        if changed.is_some() || until < deadline {
            // Keep the episode (tries, cause) when a change rearms the wait.
            record = store
                .update(
                    COLL_WAKE_PAUSES,
                    &record.id,
                    Some(record.version),
                    &mut |current| {
                        current.fields.insert(
                            "retry_after_ms".into(),
                            JsonValue::Number(JsonNumber::Unsigned(until)),
                        );
                        if let Some(signature_now) = &changed {
                            current.fields.insert(
                                "signature".into(),
                                JsonValue::String(signature_now.clone()),
                            );
                        }
                        Ok(None)
                    },
                )?
                .value;
        }
        // A short wait (an agent busy for a moment) is not worth a notice.
        if (tries >= NOT_SENT_NOTICE_AFTER
            || signature.is_some()
            || child_reason::filesystem_refusal(&cause))
            && let Err(error) = notify_not_sent(
                runner,
                project_id,
                wake,
                &record,
                &cause,
                tries >= watch::NOT_SENT_SAME_LIMIT && signature.is_some(),
            )
        {
            first_error.get_or_insert(error);
        }
        if until > now {
            let display = if tries >= NOT_SENT_NOTICE_AFTER && signature.is_none() {
                watch::retry_words(&cause, until)
            } else {
                cause
            };
            waits.insert(record.id.clone(), (until, display));
        }
    }
    Ok(waits)
}

/// Repair hint for a turn that never started, in English and zh-TW (T8).
/// None when the cause already says what happens next (a momentary hold or
/// memory pressure): those retry themselves.
fn not_sent_hint(cause: &str, agent_id: &str, project_id: &str) -> Option<(String, String)> {
    if child_reason::filesystem_refusal(cause) {
        return Some((
            "Check the named entry and restore the expected file or folder before retrying".into(),
            "請檢查指出的項目，恢復預期的檔案或目錄後再重試".into(),
        ));
    }
    let cause = cause.to_lowercase();
    if cause.contains("linux_login_renew_unavailable") {
        return None;
    }
    if cause.contains("linux_login_sign_in_again")
        || cause.contains("linux_login_write_back_failed")
    {
        return Some((
            "Run `wefton login status` to see which tool needs `wefton login <tool>` or disk space/permissions".into(),
            "請執行 `wefton login status` 查看哪個工具需要 `wefton login <tool>` 或檢查磁碟空間／權限".into(),
        ));
    }
    if ["busy", "lock", "memory", "disk"]
        .iter()
        .any(|word| cause.contains(word))
    {
        return None;
    }
    let set_model = |flag: &str, placeholder: &str| {
        wefton_foundation::next_command::PrintedCommand::wefton(&["agent", "set-model"])
            .flag("agent", agent_id)
            .flag_raw(flag, placeholder)
            .flag("project", project_id)
    };
    let usage_status =
        wefton_foundation::next_command::PrintedCommand::wefton(&["usage", "status"])
            .flag("project", project_id);
    let runner_status =
        wefton_foundation::next_command::PrintedCommand::wefton(&["runner", "status"])
            .flag("project", project_id);
    let (en, zh) = if cause.contains("effort") {
        let command = set_model("effort", "<effort>");
        (
            format!("Set an admitted effort: `{command}`"),
            format!("設定允許的 effort：`{command}`"),
        )
    } else if cause.contains("model") || cause.contains("cannot launch") {
        let command = set_model("model", "<model>");
        (
            format!("Set an admitted model: `{command}`"),
            format!("設定允許的模型：`{command}`"),
        )
    } else if ["binary", "signed", "admission", "unverified", "release"]
        .iter()
        .any(|word| cause.contains(word))
    {
        (
            "Check runtime admission with `wefton doctor`".to_string(),
            "以 `wefton doctor` 檢查執行環境准入".to_string(),
        )
    } else if ["quota", "hold", "pacing", "budget"]
        .iter()
        .any(|word| cause.contains(word))
    {
        (
            format!("See `{usage_status}`"),
            format!("請看 `{usage_status}`"),
        )
    } else {
        (
            format!("See `{runner_status}` for the waiting agent and its error"),
            format!("請看 `{runner_status}` 找等待中的代理與錯誤"),
        )
    };
    Some((en, zh))
}

/// The leader notice for a turn that never started. The notice belongs
/// to the waiting worker, so `wait --agent <worker>` delivers it; a
/// runner-owned agent would hide it from the worker's watch.
fn not_started_notice(
    agent_id: &str,
    record_id: &str,
    since_ms: u64,
    cause: &str,
    waits: bool,
    project_id: &str,
    at_ms: u64,
) -> wefton_state_ports::leader_inbox::Notice {
    let next = if waits {
        ". Retries when settings, opened home paths, usage or holds change, or after an hour. / 設定、已開放的家目錄路徑、用量或暫停狀態改變時重試，最晚一小時後重試。"
    } else {
        ""
    };
    let digest = wefton_foundation::sha256_hex::sha256_hex(cause.as_bytes());
    let hint = not_sent_hint(cause, agent_id, project_id)
        .map(|(en, zh)| format!(" Next: {en} / 下一步：{zh}"))
        .unwrap_or_default();
    let text = format!(
        "message {record_id} to {agent_id} is still waiting, nothing was sent: {cause} / 訊息 {record_id}（代理 {agent_id}）仍在等待，尚未送出任何內容：{cause}{next}{hint}"
    );
    wefton_state_ports::leader_inbox::Notice {
        id: format!("turn-not-started:{agent_id}:{record_id}:{since_ms}:{digest:.32}"),
        kind: "turn_not_started".to_string(),
        agent: agent_id.to_string(),
        text,
        at_ms,
    }
}

/// Tell the leader once for each agent and cause.
fn notify_not_sent(
    runner: &RunnerService,
    project_id: &str,
    wake: &WakeConfig,
    record: &StoredRecord,
    cause: &str,
    waits: bool,
) -> Result<(), WeftonError> {
    let agent_id = text_field(record, "agent_id").unwrap_or_default();
    let store = runner._state.store();
    if let Some(message) = store.get(COLL_MESSAGES, &record.id)?
        && !wefton_feature_ports::task_wait::delivery_message(store, &message)?
    {
        return Ok(());
    }
    let mut notice = not_started_notice(
        &agent_id,
        &record.id,
        u64_field(record, "since_ms", 0),
        cause,
        waits,
        project_id,
        now_ms(runner, project_id)?,
    );
    // Keep the notice identity stable across retries of this same cause.
    if !waits && u64_field(record, "tries", 0) >= NOT_SENT_NOTICE_AFTER {
        notice.text.push(' ');
        notice.text.push_str(&watch::retry_words(
            "",
            u64_field(record, "retry_after_ms", 0),
        ));
    }
    super::daemon::queue_leader_notice(
        runner,
        project_id,
        "runner.turn_waiting",
        &wake.actor,
        "turn_not_started",
        BTreeMap::from([
            (
                "messageId".to_string(),
                JsonValue::String(record.id.clone()),
            ),
            ("agentId".to_string(), JsonValue::String(agent_id.clone())),
        ]),
        notice,
    )
}

/// Only a proven-healthy disk clears a shortage. An unavailable policy
/// defers starts, while an unknown disk reading alone still allows them.
enum DiskRead {
    PolicyUnavailable,
    Short(String),
    Healthy,
    Unknown,
}

fn disk_read(runner: &RunnerService, wake: &WakeConfig, project_id: &str) -> DiskRead {
    let Some(limits) = project_retention_limits(runner._state.as_ref(), project_id) else {
        return DiskRead::PolicyUnavailable;
    };
    let Ok((total, free)) = runner._state.filesystem().disk_space(&wake.data_dir) else {
        return DiskRead::Unknown;
    };
    if total == 0 || free > total {
        return DiskRead::Unknown;
    }
    let level = wefton_policy_rules::disk_guard::disk_level(total, free, &limits);
    if matches!(
        level,
        wefton_policy_rules::disk_guard::DiskLevel::Warn
            | wefton_policy_rules::disk_guard::DiskLevel::Floor
    ) {
        start_disk_cleaning(runner, project_id);
    } else {
        // Only a confirmed recovery above the warning threshold ends
        // this cleaning episode. Unknown readings returned early.
        runner
            .disk_clean_started
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }
    if matches!(level, wefton_policy_rules::disk_guard::DiskLevel::Floor) {
        DiskRead::Short(wefton_policy_rules::disk_guard::disk_message(
            level,
            free,
            total,
            &wake.data_dir,
            &limits,
        ))
    } else {
        DiskRead::Healthy
    }
}

/// An absent override uses defaults. A read error or invalid override must
/// not authorize a launch or clear a previous shortage.
fn project_retention_limits(
    state: &dyn wefton_state_ports::store::StatePorts,
    project_id: &str,
) -> Option<JsonValue> {
    let project = state.root_store().get("projects", project_id).ok()?;
    let limits = match project.as_ref().and_then(|row| row.fields.get("policy")) {
        Some(JsonValue::Object(policy)) => policy.get("limits"),
        None | Some(JsonValue::Null) => None,
        _ => return None,
    };
    let defaults = JsonValue::Object(BTreeMap::new());
    let limits = match limits {
        None | Some(JsonValue::Null) => &defaults,
        Some(value) => value,
    };
    wefton_policy_rules::policy_limits::retention_limits_of(limits).ok()
}

fn start_disk_cleaning(runner: &RunnerService, project_id: &str) {
    if runner
        .disk_clean_started
        .swap(true, std::sync::atomic::Ordering::SeqCst)
    {
        return;
    }
    if let Some(maintenance) = &runner.maintenance {
        let _ = maintenance(project_id);
    }
}

fn notify_disk_short(
    runner: &RunnerService,
    project_id: &str,
    wake: &WakeConfig,
    cause: &str,
) -> Result<(), WeftonError> {
    let notice = wefton_state_ports::leader_inbox::Notice {
        id: format!("disk-short:{project_id}"),
        kind: "disk_short".to_string(),
        agent: String::new(),
        text: format!(
            "no turn starts while the disk is too full: {cause} / 磁碟空間不足，暫不啟動回合：{cause}"
        ),
        at_ms: now_ms(runner, project_id)?,
    };
    super::daemon::queue_leader_notice(
        runner,
        project_id,
        "runner.disk_short",
        &wake.actor,
        "disk_short",
        BTreeMap::new(),
        notice,
    )
}

/// Why no agent may start now, or `None` when memory allows it.
fn memory_short(runner: &RunnerService, floor: Option<u64>) -> Option<String> {
    let (total, available) = runner._state.filesystem().memory_mb()?;
    let floor = floor.unwrap_or_else(|| (total / 10).clamp(512, 4096));
    (available < floor).then(|| {
        format!(
            "{available} MB of memory available, under the floor of {floor} MB (runner.memory_floor_mb); starts when memory is back / 可用記憶體 {available} MB，低於下限 {floor} MB，記憶體回來後自動啟動"
        )
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningRow {
    pub project_id: String,
    pub agent_id: String,
    pub message_id: String,
    pub run_id: String,
    pub pid: u32,
    pub process_started_at: Option<u64>,
    pub runtime: Option<String>,
    pub now_ms: u64,
}

pub fn write_running_row(
    store: &dyn wefton_state_ports::store::StorePort,
    row: &RunningRow,
) -> Result<(), WeftonError> {
    write_running_row_with_tree(store, row, None)
}

fn write_running_row_with_tree(
    store: &dyn wefton_state_ports::store::StorePort,
    row: &RunningRow,
    tree_id: Option<&str>,
) -> Result<(), WeftonError> {
    let mut fields = BTreeMap::from([
        (
            "project_id".to_string(),
            JsonValue::String(row.project_id.clone()),
        ),
        (
            "agent_id".to_string(),
            JsonValue::String(row.agent_id.clone()),
        ),
        (
            "pid".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(u64::from(row.pid))),
        ),
        (
            "message_id".to_string(),
            JsonValue::String(row.message_id.clone()),
        ),
        ("run_id".to_string(), JsonValue::String(row.run_id.clone())),
        (
            "started_ms".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(row.now_ms)),
        ),
        (
            "last_activity_ms".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(row.now_ms)),
        ),
    ]);
    fields.insert(
        "started_at".into(),
        JsonValue::Number(JsonNumber::Unsigned(row.now_ms)),
    );
    fields.insert(
        "last_activity_at".into(),
        JsonValue::Number(JsonNumber::Unsigned(row.now_ms)),
    );
    if let Some(runtime) = &row.runtime {
        fields.insert("runtime".into(), JsonValue::String(runtime.clone()));
    }
    fields.insert(
        "process_started_at".into(),
        row.process_started_at
            .map(|ms| JsonValue::Number(JsonNumber::Unsigned(ms)))
            .unwrap_or(JsonValue::Null),
    );
    if let Some(tree_id) = tree_id {
        fields.insert("tree_id".into(), JsonValue::String(tree_id.into()));
    }
    store.insert(
        COLL_RUNNING,
        &wefton_state_ports::store::InsertRecord {
            id: format!("{}:{}", row.project_id, row.agent_id),
            fields,
        },
    )?;
    Ok(())
}

mod spawn;
mod watch;
use spawn::{spawn_child, watch_started};
pub use watch::note_child_activity;
use watch::{WatchRequest, drain_detached, watch_child};

/// Ask the process port to end one child tree; true when it is confirmed gone.
pub(super) fn close_child(
    process: &dyn wefton_execution_ports::process::ProcessPort,
    tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    reason: &str,
    mode: wefton_contracts::platform_tree_records::TreeCloseMode,
) -> bool {
    use wefton_contracts::platform_tree_records::{TreeCloseRequest, TreeCloseStatus};
    process
        .close_tree(&TreeCloseRequest {
            interface_revision: tree.interface_revision.clone(),
            schema_version: tree.schema_version,
            request_id: tree.request_id.clone(),
            scope: tree.scope.clone(),
            reason_code: reason.into(),
            tree: tree.clone(),
            mode,
            reason: reason.into(),
            deadline: wefton_contracts::platform_records::PlatformDeadline {
                operation_id: reason.into(),
                phase: "close".into(),
                remaining_ms: 5000,
                absolute_not_after_utc: None,
                clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
            },
            cancel_ref: String::new(),
        })
        .is_ok_and(|result| {
            matches!(
                result.status,
                TreeCloseStatus::VerifiedDead | TreeCloseStatus::AlreadyGone
            )
        })
}

pub(super) fn stop_children(runner: &RunnerService, project_id: &str) -> Result<(), WeftonError> {
    let closed = close_children(runner);
    // Closing a process tree does not finish its watcher's store writes.
    // An output pipe can also outlive the tree and keep its watcher open.
    let remaining = runner.child_wake.wait_for_watchers(Duration::from_secs(3));
    if remaining != 0 {
        wefton_foundation::eprintln_clean!(
            "wefton runner {project_id}: {remaining} wake watcher(s) still open at shutdown"
        );
    }
    closed
}

pub(super) fn close_children(runner: &RunnerService) -> Result<(), WeftonError> {
    // A child ended from here did not fail its message.
    runner
        .stopping
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let trees = runner
        .wake_trees
        .lock()
        .map_err(|_| {
            err(
                ErrorCode::IoError,
                "Wake tree lock failed / 喚醒程序樹鎖定失敗",
                BTreeMap::new(),
            )
        })?
        .clone();
    // Every listed tree is closed, exited or not: an exited child can still
    // leave descendants behind, and only the tree handle reaches them. A
    // close that fails for an already-exited child is best-effort; a live one
    // that cannot be closed is named, after all the others were tried.
    let left: Vec<String> = trees
        .iter()
        .filter(|(tree, exited)| {
            !close_child(
                runner._process.as_ref(),
                tree,
                "runner_stop",
                wefton_contracts::platform_tree_records::TreeCloseMode::Cancel,
            ) && !exited
        })
        .map(|(tree, _)| tree.root_pid.to_string())
        .collect();
    if !left.is_empty() {
        return Err(conflict(
            &format!(
                "child shutdown unconfirmed for process {} / 無法確認子程序已停止：{}",
                left.join(", "),
                left.join(", ")
            ),
            "child_stop_unconfirmed",
            BTreeMap::new(),
        ));
    }
    Ok(())
}

#[cfg(feature = "stall-zero-b")]
pub(super) fn uncertain_row(
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    agent: &str,
) -> Result<Option<StoredRecord>, WeftonError> {
    store.get(uncertain::COLLECTION, &uncertain::id(project, agent))
}

#[cfg(test)]
mod tests;

//! Durable per-task loop-guard record.
//!
//! A task carries a small `loopguard` object in its stored fields:
//! the still-OPEN acceptance conditions plus a hop budget that survives
//! continuations, reworks and hand-offs. Worker reports may advance the
//! record (turn outcomes, progress fingerprints) but can never reset the
//! hop counter; only the runner sweep consumes the budget through
//! follow-up turns.

use std::collections::BTreeMap;

use wefton_contracts::stall_zero::TurnOutcomeV1;
use wefton_foundation::core_error::{JsonNumber, JsonValue};

/// Default per-task turn budget when the task names none.
pub const DEFAULT_HOPS_MAX: u32 = 8;
/// Consecutive turns without progress before a task parks as STALLED.
pub const MAX_NO_PROGRESS_TURNS: u32 = 2;
/// Follow-up sends per report revision before the sweep parks the task.
pub const MAX_FOLLOWUP_ATTEMPTS: u32 = 3;

/// Stored field holding the loop-guard record.
pub const FIELD: &str = "loopguard";
/// Stored field holding the last machine turn outcome.
pub const OUTCOME_FIELD: &str = "lastTurnOutcome";

/// Stable reason codes (also the notice/audit discriminators).
pub const REASON_SPAWN_FAILED: &str = "task_followup_spawn_failed";
pub const REASON_HOP_LIMIT: &str = "task_hop_limit";
pub const REASON_NO_PROGRESS: &str = "task_no_progress";
pub const REASON_PARTIAL_BREACH: &str = "task_partial_breach";

/// Follow-up message kind. Follow-ups are owned by the loop-guard sweep,
/// never by the message-driven wake round.
pub const FOLLOWUP_KIND: &str = "loopguard_followup";

fn s(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn u(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

pub fn outcome_text(outcome: TurnOutcomeV1) -> &'static str {
    match outcome {
        TurnOutcomeV1::Done => "done",
        TurnOutcomeV1::Blocked => "blocked",
        TurnOutcomeV1::Partial => "partial",
    }
}

pub fn parse_outcome(text: &str) -> Option<TurnOutcomeV1> {
    match text {
        "done" => Some(TurnOutcomeV1::Done),
        "blocked" => Some(TurnOutcomeV1::Blocked),
        "partial" => Some(TurnOutcomeV1::Partial),
        _ => None,
    }
}

/// Durable loop-guard state decoded from a task row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoopguardState {
    pub open_conditions: Vec<String>,
    pub hops_used: u32,
    pub hops_max: u32,
    pub no_progress_turns: u32,
    pub last_fingerprint: Option<String>,
    pub base_fingerprint: String,
    pub last_outcome: Option<TurnOutcomeV1>,
    pub continued_from_revision: Option<u64>,
    pub followup_attempts: u32,
    pub stalled: bool,
    pub hop_exhausted: bool,
}

fn strings(value: Option<&JsonValue>) -> Vec<String> {
    match value {
        Some(JsonValue::Array(items)) => items
            .iter()
            .filter_map(|item| match item {
                JsonValue::String(text) => Some(text.clone()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn u32_field(fields: &BTreeMap<String, JsonValue>, key: &str, default: u32) -> u32 {
    match fields.get(key) {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => {
            u32::try_from(*value).unwrap_or(default)
        }
        _ => default,
    }
}

fn opt_string(fields: &BTreeMap<String, JsonValue>, key: &str) -> Option<String> {
    match fields.get(key) {
        Some(JsonValue::String(value)) => Some(value.clone()),
        _ => None,
    }
}

fn opt_u64(fields: &BTreeMap<String, JsonValue>, key: &str) -> Option<u64> {
    match fields.get(key) {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => Some(*value),
        _ => None,
    }
}

/// Read the loop-guard record from stored task fields. Tasks written before
/// this record existed decode to defaults: open conditions fall back to the
/// task's acceptance criteria, the hop budget to 8, the baseline fingerprint
/// to the empty-evidence digest.
pub fn read(fields: &BTreeMap<String, JsonValue>) -> LoopguardState {
    let record = match fields.get(FIELD) {
        Some(JsonValue::Object(record)) => record.clone(),
        _ => BTreeMap::new(),
    };
    let open_conditions = match record.get("openConditions") {
        // A stored (possibly empty) list is authoritative: completion clears
        // it. Only rows without the key fall back to the acceptance criteria.
        Some(JsonValue::Array(_)) => strings(record.get("openConditions")),
        _ => strings(fields.get("acceptanceCriteria")),
    };
    LoopguardState {
        open_conditions,
        hops_used: u32_field(&record, "hopsUsed", 0),
        hops_max: u32_field(&record, "hopsMax", DEFAULT_HOPS_MAX).max(1),
        no_progress_turns: u32_field(&record, "noProgressTurns", 0),
        last_fingerprint: opt_string(&record, "lastFingerprint"),
        base_fingerprint: opt_string(&record, "baseFingerprint").unwrap_or_else(empty_fingerprint),
        last_outcome: opt_string(fields, OUTCOME_FIELD).and_then(|text| parse_outcome(&text)),
        continued_from_revision: opt_u64(&record, "continuedFromRevision"),
        followup_attempts: u32_field(&record, "followupAttempts", 0),
        stalled: matches!(record.get("state"), Some(JsonValue::String(state)) if state == "stalled"),
        hop_exhausted: matches!(record.get("state"), Some(JsonValue::String(state)) if state == "hop_exhausted"),
    }
}

/// Encode a loop-guard state as the stored `loopguard` object.
pub fn encode(state: &LoopguardState) -> JsonValue {
    let mut fields = BTreeMap::new();
    fields.insert(
        "openConditions".into(),
        JsonValue::Array(state.open_conditions.iter().map(|c| s(c)).collect()),
    );
    fields.insert("hopsUsed".into(), u(u64::from(state.hops_used)));
    fields.insert("hopsMax".into(), u(u64::from(state.hops_max)));
    fields.insert(
        "noProgressTurns".into(),
        u(u64::from(state.no_progress_turns)),
    );
    fields.insert(
        "lastFingerprint".into(),
        state.last_fingerprint.as_deref().map_or(JsonValue::Null, s),
    );
    fields.insert("baseFingerprint".into(), s(&state.base_fingerprint));
    fields.insert(
        "continuedFromRevision".into(),
        state.continued_from_revision.map_or(JsonValue::Null, u),
    );
    fields.insert(
        "followupAttempts".into(),
        u(u64::from(state.followup_attempts)),
    );
    let task_state = if state.stalled {
        "stalled"
    } else if state.hop_exhausted {
        "hop_exhausted"
    } else {
        "open"
    };
    fields.insert("state".into(), s(task_state));
    JsonValue::Object(fields)
}

/// Initial record for a new task: open conditions mirror the acceptance
/// criteria, the budget defaults to 8 unless the creation request names one,
/// and the baseline fingerprint carries the creation-time worktree tip.
pub fn initial(
    open_conditions: &[String],
    hops_max: Option<u32>,
    base_tip: Option<&str>,
) -> JsonValue {
    encode(&LoopguardState {
        open_conditions: open_conditions.to_vec(),
        hops_used: 0,
        hops_max: hops_max.unwrap_or(DEFAULT_HOPS_MAX).max(1),
        no_progress_turns: 0,
        last_fingerprint: None,
        base_fingerprint: fingerprint(base_tip, &[], &[], &[]),
        last_outcome: None,
        continued_from_revision: None,
        followup_attempts: 0,
        stalled: false,
        hop_exhausted: false,
    })
}

/// Canonical progress fingerprint: the live worktree tip plus the check
/// lines, check values and artifact values the turn reported. Two turns with
/// the same fingerprint showed no progress (no new commit, no changed
/// worktree evidence, no new check output).
pub fn fingerprint(
    tip: Option<&str>,
    check_lines: &[String],
    checks: &[JsonValue],
    artifacts: &[JsonValue],
) -> String {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(tip.unwrap_or("").as_bytes());
    bytes.push(0);
    for line in check_lines {
        bytes.extend_from_slice(line.as_bytes());
        bytes.push(0);
    }
    for value in checks.iter().chain(artifacts.iter()) {
        bytes.extend_from_slice(canonical(value).as_bytes());
        bytes.push(0);
    }
    wefton_foundation::sha256_hex(&bytes)
}

fn canonical(value: &JsonValue) -> String {
    match value {
        JsonValue::Null => "null".into(),
        JsonValue::Bool(true) => "true".into(),
        JsonValue::Bool(false) => "false".into(),
        JsonValue::Number(JsonNumber::Unsigned(v)) => format!("u{v}"),
        JsonValue::Number(JsonNumber::Signed(v)) => format!("i{v}"),
        JsonValue::Number(JsonNumber::Float(v)) => format!("f{v}"),
        JsonValue::String(text) => format!("s{text}"),
        JsonValue::Array(items) => {
            let mut out = String::from("a[");
            for item in items {
                out.push_str(&canonical(item));
                out.push(',');
            }
            out.push(']');
            out
        }
        JsonValue::Object(fields) => {
            let mut out = String::from("o{");
            for (key, item) in fields {
                out.push_str(key);
                out.push(':');
                out.push_str(&canonical(item));
                out.push(',');
            }
            out.push('}');
            out
        }
    }
}

/// The empty-evidence digest: the baseline for tasks whose creation tip is
/// unknown (pre-change rows, or tests without a git worktree).
pub fn empty_fingerprint() -> String {
    fingerprint(None, &[], &[], &[])
}

/// `CHECK` evidence lines in a report summary. The worker convention is
/// `  CHECK <name>: exit <code>` on its own line; any indent counts.
pub fn check_lines(summary: &str) -> Vec<String> {
    summary
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("CHECK "))
        .map(str::to_string)
        .collect()
}

/// A reply starts with a blocker line when its first non-blank line is
/// `BLOCKER:` (any indent, exact case, like the worker profile demands).
pub fn blocker_first(reply: &str) -> bool {
    reply
        .lines()
        .find(|line| !line.trim().is_empty())
        .is_some_and(|line| line.trim_start().starts_with("BLOCKER:"))
}

/// Machine outcome of one worker turn for the task it answers.
/// `task_bound` means the turn ran for a worker-role agent on a task;
/// anything else carries no task outcome.
pub fn classify_turn_outcome(
    role: &str,
    task_bound: bool,
    reply: &str,
    task_id: &str,
    description: Option<&str>,
    scope: super::worker_reply::ReportScope,
) -> Option<TurnOutcomeV1> {
    if !task_bound || !matches!(role.to_ascii_lowercase().as_str(), "worker" | "engineer") {
        return None;
    }
    match super::worker_reply::classify_worker_reply(reply, task_id, description, scope) {
        super::worker_reply::WorkerReply::Complete { .. } => Some(TurnOutcomeV1::Done),
        super::worker_reply::WorkerReply::Partial { status, .. } => {
            Some(if status == "PARTIAL BLOCKED" {
                TurnOutcomeV1::Blocked
            } else {
                TurnOutcomeV1::Partial
            })
        }
        super::worker_reply::WorkerReply::Refused(reason) => {
            Some(if reason == "worker_reply_blocker" {
                TurnOutcomeV1::Blocked
            } else {
                TurnOutcomeV1::Partial
            })
        }
        super::worker_reply::WorkerReply::NotReport => Some(TurnOutcomeV1::Partial),
    }
}

/// Runner/sweep decision for an open worker task, read from stored fields.
/// Pure: marking (stalled / hop-exhausted) and follow-up sends are the
/// caller's job, so a decision can be re-evaluated after every change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NextAction {
    /// No turn has been recorded yet; the initial dispatch owns this task.
    NoTurnYet,
    /// The task reported done (or left the open states); review owns it.
    TaskDone,
    /// The task is blocked or reported a named blocker; the leader owns it.
    TaskBlocked,
    /// Not done and not blocked: the runner starts the next turn itself.
    Continue,
    /// Two turns without progress: park as STALLED with one leader notice.
    Stalled,
    /// The turn budget is spent: stop with one leader notice.
    HopExhausted,
}

/// Decide the next action for a task row. `terminal` is true when the task
/// state already left the open worker states (REPORTED or later).
pub fn next_action(state: &LoopguardState, terminal: bool, blocked: bool) -> NextAction {
    if terminal {
        return NextAction::TaskDone;
    }
    if blocked || state.last_outcome == Some(TurnOutcomeV1::Blocked) {
        return NextAction::TaskBlocked;
    }
    match state.last_outcome {
        None => NextAction::NoTurnYet,
        Some(TurnOutcomeV1::Done) => NextAction::TaskDone,
        Some(TurnOutcomeV1::Blocked) => NextAction::TaskBlocked,
        Some(TurnOutcomeV1::Partial) => {
            if state.hops_used >= state.hops_max {
                NextAction::HopExhausted
            } else if state.no_progress_turns >= MAX_NO_PROGRESS_TURNS {
                NextAction::Stalled
            } else {
                NextAction::Continue
            }
        }
    }
}

/// What the runner does after an open partial report, using the sweep's own
/// decision. A continuation waits for infrastructure if needed, never for
/// a leader decision. No counter is changed by displaying it.
pub fn continuation_text(fields: &BTreeMap<String, JsonValue>) -> Option<String> {
    let open = matches!(fields.get("state"), Some(JsonValue::String(state)) if matches!(state.as_str(), "ASSIGNED" | "IN_PROGRESS"));
    let guard = read(fields);
    let blocked = fields.get("blocked") == Some(&JsonValue::Bool(true));
    if next_action(&guard, !open, blocked) != NextAction::Continue {
        return None;
    }
    let turn = guard.hops_used.saturating_add(1);
    let max = guard.hops_max;
    Some(format!(
        "wefton goes on with turn {turn} of at most {max}; nothing to do / wefton 自動接續第 {turn} 回合，最多 {max} 回合；無需操作"
    ))
}

#[path = "loopguard_messages.rs"]
mod notices;
pub use notices::*;
/// Audit data for a partial report with no named blocker: a contract breach.
/// EN + zh-TW text, stable reason code, never interpolated English in zh-TW.
pub fn breach_data(task_id: &str, revision: u64) -> BTreeMap<String, JsonValue> {
    [
        (
            "reason".into(),
            s(REASON_PARTIAL_BREACH),
        ),
        ("taskId".into(), s(task_id)),
        ("reportRevision".into(), u(revision)),
        (
            "message".into(),
            s("The worker filed a partial report with no named blocker; recorded as a contract breach. Finish the work or name the blocker. / 工作者提交了沒有指名阻擋的部分報告，已記為契約違反。請完成工作或指名阻擋。"),
        ),
    ]
    .into()
}

#[cfg(test)]
mod continuation_view_tests {
    use super::*;

    #[test]
    fn continuation_uses_the_sweep_decision_without_consuming_a_turn() {
        for (hops, max, no_progress, blocked, task_state, continues) in [
            (1, 8, 0, false, "IN_PROGRESS", true),
            (2, 3, 0, false, "ASSIGNED", true),
            (8, 8, 0, false, "IN_PROGRESS", false),
            (1, 8, 2, false, "IN_PROGRESS", false),
            (1, 8, 0, true, "IN_PROGRESS", false),
            (1, 8, 0, false, "REPORTED", false),
        ] {
            let fields: BTreeMap<_, _> = [
                ("state".into(), s(task_state)),
                ("blocked".into(), JsonValue::Bool(blocked)),
                (OUTCOME_FIELD.into(), s("partial")),
                (
                    FIELD.into(),
                    JsonValue::Object(
                        [
                            ("hopsUsed".into(), u(hops)),
                            ("hopsMax".into(), u(max)),
                            ("noProgressTurns".into(), u(no_progress)),
                        ]
                        .into(),
                    ),
                ),
            ]
            .into();
            let before = fields.clone();
            let shown = continuation_text(&fields);
            assert_eq!(shown.is_some(), continues, "{fields:?}");
            if let Some(shown) = shown {
                assert!(
                    shown.contains(&format!("turn {} of at most {max}", hops + 1)),
                    "{shown}"
                );
                assert!(
                    shown.contains("nothing to do") && shown.contains("無需操作"),
                    "{shown}"
                );
            }
            assert_eq!(fields, before);
        }
    }
}

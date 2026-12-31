use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

pub fn report_revision(fields: &BTreeMap<String, JsonValue>) -> Option<u64> {
    crate::required_checks::number(fields, "reportRevision").filter(|revision| *revision > 0)
}

pub fn report_delivery(
    fields: &BTreeMap<String, JsonValue>,
    revision: u64,
) -> Option<&BTreeMap<String, JsonValue>> {
    use crate::required_checks::object;
    let history = object(fields.get("reportDeliveries")?)?;
    object(history.get(&revision.to_string())?)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewSkip {
    T0,
    NotSampled,
    Off,
    T3Only,
}

impl ReviewSkip {
    pub fn reason(self) -> &'static str {
        match self {
            Self::T0 => "T0",
            Self::NotSampled => "not in the T1 sample",
            Self::Off => "review mode off",
            Self::T3Only => "t3-only",
        }
    }

    pub fn delivery_line(self) -> String {
        let previous = match self {
            Self::T0 => "review skipped: T0",
            Self::NotSampled => "not sampled",
            Self::Off => "unreviewed (off)",
            Self::T3Only => "unreviewed (t3-only)",
        };
        format!("{previous}\nnot reviewed: {}", self.reason())
    }
}

pub enum ReportReview<'a> {
    Passed {
        id: &'a str,
        line: &'a str,
    },
    Skipped {
        reason: ReviewSkip,
        task: &'a JsonValue,
    },
    AnswerNoChange,
}

pub(crate) fn current_review_seat_wait(
    fields: &BTreeMap<String, JsonValue>,
    revision: u64,
) -> bool {
    use crate::required_checks::{number, object};
    fields
        .get(wefton_contracts::review_wait::SEAT_WAIT)
        .and_then(object)
        .is_some_and(|wait| number(wait, "revision") == Some(revision))
}

/// A hand-over reopens the task for the new worker. The previous report
/// can still have an answer awaiting delivery. Reopening for the same
/// assignment (e.g. a return for rework) does not qualify.
pub fn answer_for_delivery(fields: &BTreeMap<String, JsonValue>) -> bool {
    use crate::required_checks::{number, string};
    fields.get("answerNoChange") == Some(&JsonValue::Bool(true))
        && match string(fields, "state") {
            Some("REPORTED") => true,
            Some("ASSIGNED" | "IN_PROGRESS") => matches!(
                (number(fields, "answerOwnerEpoch"), number(fields, "ownerEpoch")),
                (Some(filed), Some(now)) if filed < now
            ),
            _ => false,
        }
}

pub fn answer_unconfirmed(fields: &BTreeMap<String, JsonValue>) -> bool {
    report_revision(fields)
        .and_then(|rev| report_delivery(fields, rev))
        .is_some_and(|receipt| receipt.get("answerUnconfirmed") == Some(&JsonValue::Bool(true)))
}

/// Ask for a fresh report from the holder. A reported task must first
/// reopen, while a handed-over task can receive the request directly.
pub fn answer_retry_command(
    task: &wefton_state_ports::store::StoredRecord,
    project: &str,
    actor: Option<&str>,
) -> Option<wefton_foundation::next_command::PrintedCommand> {
    use crate::required_checks::string;
    use wefton_foundation::next_command::PrintedCommand;
    let worker = string(&task.fields, "assignee").filter(|id| !id.is_empty())?;
    let request = "Please verify the answer and file a fresh report for this task.";
    let command = match string(&task.fields, "state")? {
        "REPORTED" => PrintedCommand::wefton(&["task", "return"])
            .arg(&task.id)
            .flag("reason", request),
        "ASSIGNED" | "IN_PROGRESS" => PrintedCommand::wefton(&["message", "send"])
            .arg(worker)
            .arg(request)
            .flag("task", &task.id),
        _ => return None,
    };
    Some(command.flag("project", project).opt_flag("actor", actor))
}

pub fn review_has_not_started(fields: &BTreeMap<String, JsonValue>, revision: u64) -> bool {
    use crate::required_checks::{number, object, string};
    (matches!(
        string(fields, "state"),
        Some("REPORTED" | "DONE" | "CANCELLED")
    ) || answer_for_delivery(fields))
        && string(fields, "reviewerAgentId").is_none_or(str::is_empty)
        && string(fields, "requiredCheckHold").is_none_or(str::is_empty)
        && number(fields, "reviewPartsRevision") != Some(revision)
        && !fields.get("reviews").is_some_and(|reviews| match reviews {
            JsonValue::Array(rows) => rows.iter().any(|row| {
                object(row).is_some_and(|row| number(row, "reportRevision") == Some(revision))
            }),
            JsonValue::Null => false,
            _ => true,
        })
}

/// The review policy for an undelivered report. The standard policy samples
/// T1 only when the instruction check and any queued review permit a skip.
pub fn review_skip_for_report(
    fields: &BTreeMap<String, JsonValue>,
    mode: &str,
    instructions_changed: impl FnOnce() -> Result<bool, WeftonError>,
    sampled: impl FnOnce() -> Result<bool, WeftonError>,
) -> Result<Option<ReviewSkip>, WeftonError> {
    use crate::required_checks::{object, string};
    let Some(revision) = report_revision(fields) else {
        return Ok(None);
    };
    // A report that no dispatch planned a review for is outside the policy.
    let Some(plan) = fields.get("reviewPlan").and_then(object) else {
        return Ok(None);
    };
    let kind = string(plan, "review");
    let seat_wait = current_review_seat_wait(fields, revision);
    if report_delivery(fields, revision).is_some() || !review_has_not_started(fields, revision) {
        return Ok(None);
    }
    if mode == "off" {
        let _ = instructions_changed();
        return Ok(Some(ReviewSkip::Off));
    }
    if !matches!(mode, "standard" | "t3-only") {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "invalid review.mode: expected standard, t3-only or off / review.mode 無效：應為 standard、t3-only 或 off".into(),
            details: BTreeMap::from([(
                "reason".into(),
                JsonValue::String("review_mode_invalid".into()),
            )]),
        });
    }
    if mode == "standard" && seat_wait {
        return Ok(None);
    }
    if instructions_changed()? {
        return Ok(None);
    }
    let tier = string(fields, "tier").unwrap_or("T2");
    match (mode, tier, kind) {
        ("t3-only", "T0" | "T1" | "T2", _) => Ok(Some(ReviewSkip::T3Only)),
        ("standard", "T0", Some("none")) => Ok(Some(ReviewSkip::T0)),
        ("standard", "T1", Some("sampled")) if !sampled()? => Ok(Some(ReviewSkip::NotSampled)),
        _ => Ok(None),
    }
}

/// Evidence from the system's atomic result delivery, for the exact report
/// still on the task. Current project mode does not reinterpret a receipt.
pub fn delivered_without_review(fields: &BTreeMap<String, JsonValue>) -> Option<ReviewSkip> {
    use crate::required_checks::string;
    let revision = report_revision(fields)?;
    // A dropped task can still deliver a report that was already filed.
    if !matches!(string(fields, "state"), Some("REPORTED" | "DONE"))
        || !review_has_not_started(fields, revision)
        || current_review_seat_wait(fields, revision)
    {
        return None;
    }
    let receipt = report_delivery(fields, revision)?;
    let tier = string(fields, "tier")?;
    let tip = string(fields, "tip");
    if string(receipt, "tier") != Some(tier)
        || string(receipt, "tip") != tip
        || receipt.get("ownerEpoch") != fields.get("ownerEpoch")
        || receipt.get("assignedBase") != fields.get("assignedBase")
    {
        return None;
    }
    match (string(receipt, "reviewSkip")?, tier) {
        ("T0", "T0") => Some(ReviewSkip::T0),
        ("not in the T1 sample", "T1") => Some(ReviewSkip::NotSampled),
        ("review mode off", _) => Some(ReviewSkip::Off),
        ("t3-only", "T0" | "T1" | "T2") => Some(ReviewSkip::T3Only),
        _ => None,
    }
}

pub fn delivered_review_skip(fields: &BTreeMap<String, JsonValue>) -> Option<&str> {
    delivered_without_review(fields).map(ReviewSkip::reason)
}

/// A leader's review waiver (`task close --waive-review`), kept on the
/// row for exactly the report it was given for: the stored proof (who,
/// when, revision) must be present and the stored revision and tip must
/// equal the task's present ones, so new work after the waiver needs a
/// review or a new waiver. Promotion reads the waiver as it was
/// written: an older waiver by a leader who led at that time stays
/// good, while a waiver without that proof (an old store) does not
/// promote and the text says to waive again. Returns who waived and why.
pub fn review_waiver_for_current(fields: &BTreeMap<String, JsonValue>) -> Option<(&str, &str)> {
    use crate::required_checks::{number, object, string};
    let waiver = object(fields.get("reviewWaiver")?)?;
    let by = string(waiver, "by").filter(|by| !by.trim().is_empty())?;
    let reason = string(waiver, "reason").filter(|reason| !reason.trim().is_empty())?;
    string(waiver, "at").filter(|at| !at.trim().is_empty())?;
    let revision = report_revision(fields)?;
    if number(waiver, "reportRevision") != Some(revision) {
        return None;
    }
    let tip = string(fields, "tip")?;
    if string(waiver, "tip") != Some(tip) {
        return None;
    }
    Some((by, reason))
}

/// A stored waiver that does not count for the present report: stale
/// (another revision or tip) or without the proof an old store never
/// wrote. The promotion's answer says to waive again.
pub fn review_waiver_stale(fields: &BTreeMap<String, JsonValue>) -> bool {
    use crate::required_checks::object;
    fields
        .get("reviewWaiver")
        .is_some_and(|value| object(value).is_some())
        && review_waiver_for_current(fields).is_none()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskSummary {
    pub id: String,
    pub project_id: String,
    pub creator: String,
    pub assignee: Option<String>,
    pub description: String,
    pub state: wefton_contracts::proto_vocab::TaskState,
    pub created_at: std::time::SystemTime,
    pub updated_at: std::time::SystemTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettlementResult;

/// The marker a worker swap writes with its seat move, in the same commit:
/// the seat it moves from, the verdict that decided the swap, and the swap
/// round (the global number, the position in the budget). A retry that finds
/// the marker keeps the seat; one that finds neither moves it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwapMarker {
    pub from: String,
    pub review_id: String,
    pub swap_round: u32,
}

/// The process and individual turn taking a durable message route.
pub struct RouteRun<'a> {
    pub run_id: &'a str,
    pub turn_id: &'a str,
    pub pid: u32,
    pub started_at: Option<std::time::SystemTime>,
    pub dispatch: Option<(&'a str, u64)>,
}

pub const MAX_SETTLEMENT_REPLY_BYTES: usize = 64 * 1024;

pub mod reply_evidence;

fn settlement_marker(
    omitted: usize,
    saved: Option<&reply_evidence::SavedReply>,
    not_kept_reason: Option<&str>,
) -> String {
    let marker = match saved {
        Some(saved) => {
            let kept = if saved.truncated {
                "first 16 MiB kept (ending at a UTF-8 boundary); print kept answer"
            } else {
                "print full answer"
            };
            let publication = if saved.saved_during_contention {
                "saved while the project lock was busy; "
            } else {
                ""
            };
            let recovery = if saved.truncated {
                "[The saved file does not include the rest; ask the author to resend missing text in smaller replies / 儲存的檔案不含其餘內容；請作者分段重傳遺漏文字]\n"
            } else {
                ""
            };
            format!(
                "\n[... {omitted} bytes omitted; {publication}{kept}: {}]\n{recovery}[If your channel cannot run it, ask the project leader or person to run that command / 若您的通道無法執行，請專案負責人或使用者執行該指令]\n",
                saved.command()
            )
        }
        None => {
            let reason: String = not_kept_reason
                .unwrap_or("evidence_unavailable")
                .chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .take(80)
                .collect();
            let reason = if reason.trim().is_empty() {
                "evidence_unavailable"
            } else {
                reason.trim()
            };
            format!("\n[... {omitted} bytes omitted; full answer was not kept ({reason})]\n")
        }
    };
    format!(
        "{marker}[The omitted text can affect task status; inspect the full answer or ask the author / 省略的文字可能影響任務狀態；請查看完整回覆或詢問作者]\n"
    )
}

/// Bounds a turn reply so it fits inside [`MAX_SETTLEMENT_REPLY_BYTES`].
/// Replies up to the limit are returned byte for byte unchanged. Longer replies
/// keep their head and tail cut on UTF-8 character boundaries with a marker
/// reporting how many bytes were omitted and either the command that prints
/// the saved answer or why it was not kept.
pub fn bound_settlement_reply(
    reply: &str,
    saved: Option<&reply_evidence::SavedReply>,
    not_kept_reason: Option<&str>,
) -> String {
    if reply.len() <= MAX_SETTLEMENT_REPLY_BYTES {
        return reply.to_string();
    }
    let reserved = settlement_marker(reply.len(), saved, not_kept_reason).len();
    let room = MAX_SETTLEMENT_REPLY_BYTES - reserved;
    let head_room = room / 2;
    let tail_room = room - head_room;
    let head_end = reply.floor_char_boundary(head_room);
    let tail_start = reply.ceil_char_boundary(reply.len() - tail_room);
    let head = &reply[..head_end];
    let tail = &reply[tail_start..];
    let omitted = reply.len() - head.len() - tail.len();
    let marker = settlement_marker(omitted, saved, not_kept_reason);
    let mut out = String::with_capacity(head.len() + marker.len() + tail.len());
    out.push_str(head);
    out.push_str(&marker);
    out.push_str(tail);
    out
}

fn settlement_error(
    reason: &str,
    message: impl Into<String>,
) -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::InvalidInput,
        message: message.into(),
        details: std::collections::BTreeMap::from([(
            "reason".to_string(),
            wefton_foundation::core_error::JsonValue::String(reason.to_string()),
        )]),
    }
}

/// The settled reply's storage key, bound to one session and turn.
pub fn settled_reply_id(runtime_session: &str, turn: &str) -> String {
    format!("reply:{}:{runtime_session}{turn}", runtime_session.len())
}

#[derive(Clone, PartialEq)]
pub struct ReplySettlement {
    pub project_id: String,
    pub agent_id: String,
    pub message_id: String,
    pub turn_id: String,
    pub runtime_session_id: String,
    pub reply: String,
    /// The kind of the text, stored beside it on the stage and settled
    /// rows: true unless the vendor completed the turn. Readers decode it
    /// through `TurnText::from_stored` and read directives only from a
    /// final answer.
    pub early: bool,
    pub addressed_message_ids: Vec<String>,
    pub audit: wefton_state_ports::store::AuditObligation,
}

impl ReplySettlement {
    pub fn validate(&self) -> Result<(), wefton_foundation::core_error::WeftonError> {
        if self.audit
            != reply_settlement_audit(
                &self.project_id,
                &self.agent_id,
                &self.message_id,
                &self.runtime_session_id,
                &self.turn_id,
                &self.addressed_message_ids,
            )?
        {
            return Err(settlement_error(
                "settlement_audit_binding_mismatch",
                "Invalid reply settlement audit binding",
            ));
        }
        if self.project_id.trim().is_empty() {
            return Err(settlement_error(
                "settlement_project_id_empty",
                "Invalid reply settlement: project_id is empty",
            ));
        }
        if self.agent_id.trim().is_empty() {
            return Err(settlement_error(
                "settlement_agent_id_empty",
                "Invalid reply settlement: agent_id is empty",
            ));
        }
        if self.message_id.trim().is_empty() {
            return Err(settlement_error(
                "settlement_message_id_empty",
                "Invalid reply settlement: message_id is empty",
            ));
        }
        if self.turn_id.trim().is_empty() {
            return Err(settlement_error(
                "settlement_turn_id_empty",
                "Invalid reply settlement: turn_id is empty",
            ));
        }
        if self.runtime_session_id.trim().is_empty() {
            return Err(settlement_error(
                "settlement_runtime_session_id_empty",
                "Invalid reply settlement: runtime_session_id is empty",
            ));
        }
        if self.reply.trim().is_empty() {
            return Err(settlement_error(
                "settlement_reply_empty",
                "Invalid reply settlement: reply is empty",
            ));
        }
        if self.reply.len() > MAX_SETTLEMENT_REPLY_BYTES {
            let mut err = settlement_error(
                "settlement_reply_too_large",
                format!(
                    "Invalid reply settlement: reply is {} bytes, limit is {} bytes (truncate with bound_settlement_reply before settling)",
                    self.reply.len(),
                    MAX_SETTLEMENT_REPLY_BYTES
                ),
            );
            err.details.insert(
                "bytes".to_string(),
                wefton_foundation::core_error::JsonValue::Number(
                    wefton_foundation::core_error::JsonNumber::Unsigned(self.reply.len() as u64),
                ),
            );
            err.details.insert(
                "limit".to_string(),
                wefton_foundation::core_error::JsonValue::Number(
                    wefton_foundation::core_error::JsonNumber::Unsigned(
                        MAX_SETTLEMENT_REPLY_BYTES as u64,
                    ),
                ),
            );
            return Err(err);
        }
        if self.addressed_message_ids.is_empty() {
            return Err(settlement_error(
                "settlement_addressed_messages_empty",
                "Invalid reply settlement: addressed_message_ids is empty",
            ));
        }
        let mut members = std::collections::BTreeSet::new();
        for id in &self.addressed_message_ids {
            if id.trim().is_empty() {
                return Err(settlement_error(
                    "settlement_addressed_message_id_empty",
                    "Invalid reply settlement: an addressed message id is empty",
                ));
            }
            if !members.insert(id) {
                return Err(settlement_error(
                    "settlement_addressed_message_id_duplicate",
                    format!("Invalid reply settlement: duplicate addressed message id '{id}'"),
                ));
            }
        }
        Ok(())
    }
}

pub fn reply_settlement_audit(
    project: &str,
    agent: &str,
    message: &str,
    session: &str,
    turn: &str,
    addressed: &[String],
) -> Result<wefton_state_ports::store::AuditObligation, wefton_foundation::core_error::WeftonError>
{
    use std::collections::BTreeMap;
    use wefton_foundation::core_error::JsonValue as V;
    let identity = format!(
        "reply.settle/{}:{project}{}:{session}{turn}",
        project.len(),
        session.len()
    );
    let key = format!(
        "audit.obligation/{}",
        identity
            .bytes()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    );
    let scope = V::Object(BTreeMap::from([
        ("project_id".into(), V::String(project.into())),
        ("session_id".into(), V::String(session.into())),
        ("turn_id".into(), V::String(turn.into())),
    ]));
    let data = V::Object(BTreeMap::from([
        ("outboxKey".into(), V::String(key.clone())),
        ("message_id".into(), V::String(message.into())),
        (
            "addressed_message_ids".into(),
            V::Array(addressed.iter().cloned().map(V::String).collect()),
        ),
    ]));
    let event = wefton_state_ports::audit::sanitize_audit_event(
        &format!("agent:{agent}"),
        "reply.settle",
        &scope,
        &V::String(message.into()),
        &data,
        &wefton_foundation::redact::held_value_registry(),
    )?;
    Ok(wefton_state_ports::store::AuditObligation {
        key,
        after_seq: 0,
        event,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchAction {
    Assign {
        seat: String,
        tier: String,
        review: String,
        reviewer: String,
        skills: Vec<String>,
    },
    Return {
        reasons: String,
    },
    SeatsNeeded {
        seats: Vec<(String, u32)>,
        tier: Option<String>,
        proposals: Vec<crate::sessions::SeatProposal>,
    },
}

/// What the worker's folder shows when a finished turn is checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeatCommitState {
    /// Clean folder at a new commit of its own (`head != base`).
    NewCommit(String),
    /// Clean folder still at the task's base commit (`head == base`).
    Unchanged(String),
    /// Dirty folder, missing worktree, or cannot be confirmed.
    UnknownOrDirty,
}

/// The commit a worker turn can file on Linux.
#[derive(Clone, Copy)]
pub enum WorkerReportCommit<'a> {
    /// Full commit read from the assigned branch after the turn stopped.
    Observed(&'a str),
    /// Worker claim to verify when no commit was observed.
    Claimed(&'a str),
}

/// Field to include in a completed write report on this host.
pub const WORKER_REPORT_TIP_FIELD: &str = if cfg!(windows) { " tip=<commit>" } else { "" };

pub trait MessageService: Send + Sync {
    fn dispatch_events(&self) -> Option<&dyn crate::stall_zero::DispatchEventsPort> {
        None
    }
    fn result_consumption(&self) -> Option<&dyn crate::stall_zero::ResultConsumptionPort> {
        None
    }
    fn sample_review(
        &self,
        _project: &str,
        _task: &str,
        _revision: u64,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "Review sampling unavailable".into(),
            details: Default::default(),
        })
    }
    fn auto_review_failed(
        &self,
        _project: &str,
        _task: &str,
        _actor: &str,
        _reason: &str,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "Auto-review auditing unavailable".into(),
            details: Default::default(),
        })
    }
    /// Keep a finished result that had no leader to receive it. The next
    /// lease holder is given it; nothing with a result is thrown away.
    fn plan_leader_task(
        &self,
        _task: &str,
        _actor: &str,
        _tier: Option<&str>,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Ok(())
    }
    /// Remembers which vendors can work here and tells the leader once when
    /// one vendor becomes several or several become one. The review mode
    /// never changes by itself.
    fn note_vendors(
        &self,
        _project: &str,
        _from: &str,
        _admitted: &[String],
        _working: &[String],
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Ok(())
    }
    fn review_mode(
        &self,
        _project: &str,
        _task_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "review mode unavailable / 無法取得審查模式".into(),
            details: Default::default(),
        })
    }
    fn result_candidates(
        &self,
        _project: &str,
    ) -> Result<Vec<String>, wefton_foundation::core_error::WeftonError> {
        Ok(Vec::new())
    }

    fn give_report_result(
        &self,
        _project: &str,
        _task: &str,
        _revision: u64,
        _review: ReportReview<'_>,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        Ok(false)
    }
    fn lock_dispatch_replies(
        &self,
        _project: &str,
    ) -> Result<
        Box<dyn wefton_state_ports::store::AdvisoryLock>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "Dispatch lock unavailable".into(),
            details: Default::default(),
        })
    }
    fn dispatch_applied(
        &self,
        _project: &str,
        _key: &str,
    ) -> Result<
        Option<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "Dispatch markers unavailable".into(),
            details: Default::default(),
        })
    }
    fn record_dispatch_applied(
        &self,
        _project: &str,
        _key: &str,
        _outcome: &wefton_foundation::core_error::JsonValue,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "Dispatch markers unavailable".into(),
            details: Default::default(),
        })
    }
    fn dispatch_unusable(
        &self,
        _project_id: &str,
        _task_id: &str,
        _actor: &str,
        _reason: &str,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "Dispatch auditing unavailable".into(),
            details: Default::default(),
        })
    }
    fn dispatch_lines_refused(
        &self,
        _project_id: &str,
        _task_id: &str,
        _actor: &str,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "Dispatch auditing unavailable".into(),
            details: Default::default(),
        })
    }
    fn dispatch_skills_refused(
        &self,
        _project_id: &str,
        _task_id: &str,
        _actor: &str,
        _skills: &str,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "Dispatch auditing unavailable".into(),
            details: Default::default(),
        })
    }

    fn dispatch_action(
        &self,
        _task_id: &str,
        _actor: &str,
        _action: &DispatchAction,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "Dispatcher task actions are unavailable".into(),
            details: std::collections::BTreeMap::new(),
        })
    }
    fn tasks(
        &self,
        _project_id: &str,
    ) -> Result<Vec<crate::messages::TaskSummary>, wefton_foundation::core_error::WeftonError>;
    fn queued_tasks(
        &self,
        _project_id: &str,
    ) -> Result<Vec<crate::messages::TaskSummary>, wefton_foundation::core_error::WeftonError>;
    fn eligibility(
        &self,
        _project_id: &str,
        _evaluated_bindings: &[String],
        _evaluation_id: &str,
    ) -> Result<
        wefton_contracts::usage_records::EligibilitySnapshot,
        wefton_foundation::core_error::WeftonError,
    >;
    fn accept_notice(
        &self,
        _candidate: &wefton_contracts::usage_outcome_records::UsageNoticeCandidate,
    ) -> Result<
        wefton_contracts::usage_outcome_records::UsageDeliveryReceipt,
        wefton_foundation::core_error::WeftonError,
    >;
    fn receipt(
        &self,
        _key: &wefton_contracts::usage_outcome_records::UsageNoticeKey,
    ) -> Result<
        wefton_contracts::usage_outcome_records::UsageDeliveryReceipt,
        wefton_foundation::core_error::WeftonError,
    >;
    fn escalate_wake(
        &self,
        _intent: &wefton_contracts::usage_outcome_records::WakeEscalationIntent,
    ) -> Result<
        wefton_contracts::usage_outcome_records::UsageDeliveryReceipt,
        wefton_foundation::core_error::WeftonError,
    >;
    fn settle(
        &self,
        _task_id: &str,
    ) -> Result<crate::messages::SettlementResult, wefton_foundation::core_error::WeftonError>;
    fn send(
        &self,
        _input: &wefton_contracts::proto_envelope::EnvelopeInput,
    ) -> Result<
        wefton_contracts::proto_envelope::Envelope,
        wefton_foundation::core_error::WeftonError,
    >;
    /// Send a user notice whose key stays in force for as long as its
    /// message is retained. Call through the notice policy for replay handling.
    fn send_notice_envelope(
        &self,
        input: &wefton_contracts::proto_envelope::EnvelopeInput,
    ) -> Result<
        wefton_contracts::proto_envelope::Envelope,
        wefton_foundation::core_error::WeftonError,
    > {
        self.send(input)
    }
    fn send_review_assignment(
        &self,
        input: &wefton_contracts::proto_envelope::EnvelopeInput,
        _requester: &str,
    ) -> Result<
        wefton_contracts::proto_envelope::Envelope,
        wefton_foundation::core_error::WeftonError,
    > {
        self.send(input)
    }
    fn get_task(
        &self,
        _task_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    fn create_task(
        &self,
        _project_id: &str,
        _actor: &str,
        _description: &str,
        _acceptance_criteria: &[String],
        _dependencies: &[String],
        _assignee_agent_id: Option<&str>,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    /// Give an assigned task to another seat, keeping its rework state.
    /// The seat move, the swap marker, the owner epoch, and the swap round
    /// are written in one commit, so a retry sees either everything or
    /// nothing. Returns where the earlier worker's commits are in the new
    /// seat.
    fn hand_task_to_seat(
        &self,
        _project_id: &str,
        _task_id: &str,
        _seat: &str,
        _marker: &SwapMarker,
    ) -> Result<Option<String>, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "handing a task to another seat is not available here".into(),
            details: Default::default(),
        })
    }
    fn delegate_task(
        &self,
        _task_id: &str,
        _actor: &str,
        _agent_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    fn report_task(
        &self,
        _task_id: &str,
        _actor: &str,
        _artifacts: &[wefton_foundation::core_error::JsonValue],
        _checks: &[wefton_foundation::core_error::JsonValue],
        _summary: Option<&str>,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    /// What the worker's folder shows when a finished turn is checked.
    fn seat_commit_state(
        &self,
        task_id: &str,
    ) -> Result<SeatCommitState, wefton_foundation::core_error::WeftonError> {
        Ok(match self.own_new_commit(task_id)? {
            Some(tip) => SeatCommitState::NewCommit(tip),
            None => SeatCommitState::UnknownOrDirty,
        })
    }
    /// The new commit of its own that the task's assignee folder stands at, with
    /// nothing uncommitted; `None` when there is none or it cannot be asked.
    fn own_new_commit(
        &self,
        _task_id: &str,
    ) -> Result<Option<String>, wefton_foundation::core_error::WeftonError> {
        Ok(None)
    }
    /// Files a report and starts nothing: for a caller that has a store
    /// command open. It calls [`Self::after_task_report`] once that command
    /// has closed, since what follows a report takes the review lock, which
    /// comes before the project lock.
    fn file_task_at_epoch(
        &self,
        task_id: &str,
        actor: &str,
        artifacts: &[wefton_foundation::core_error::JsonValue],
        checks: &[wefton_foundation::core_error::JsonValue],
        summary: Option<&str>,
        epoch: u64,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        self.report_task_at_epoch(task_id, actor, artifacts, checks, summary, epoch)
    }
    /// Files a report carrying the report line's label as written: a typed
    /// value beside the bound id, never parsed out of reply text. The audit
    /// for the report carries it as `writtenLabel`. The default keeps the
    /// old behavior. The production service audits the label and verifies
    /// the supplied commit against the assigned branch on Linux.
    #[allow(clippy::too_many_arguments)]
    fn file_task_report_with_label(
        &self,
        task_id: &str,
        actor: &str,
        artifacts: &[wefton_foundation::core_error::JsonValue],
        checks: &[wefton_foundation::core_error::JsonValue],
        summary: Option<&str>,
        epoch: u64,
        written_label: Option<&str>,
        commit: Option<WorkerReportCommit<'_>>,
        source: Option<crate::launch_judge::ReportRun<'_>>,
    ) -> Result<crate::FilingOutcome, wefton_foundation::core_error::WeftonError> {
        let _ = (written_label, commit, source);
        self.file_task_at_epoch(task_id, actor, artifacts, checks, summary, epoch)
            .map(crate::FilingOutcome::Filed)
    }
    /// What follows a filed report: the automatic review. A failure is
    /// audited, never returned: the report is in.
    fn after_task_report(&self, _project_id: &str, _task_id: &str, _actor: &str) {}
    fn report_task_at_epoch(
        &self,
        _task_id: &str,
        _actor: &str,
        _artifacts: &[wefton_foundation::core_error::JsonValue],
        _checks: &[wefton_foundation::core_error::JsonValue],
        _summary: Option<&str>,
        epoch: u64,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        if epoch != 0 {
            use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
            return Err(WeftonError {
                code: ErrorCode::Forbidden,
                message: "Task ownership cannot be confirmed. / 無法確認任務歸屬。".into(),
                details: [(
                    "reason".into(),
                    JsonValue::String("task_owner_fenced".into()),
                )]
                .into(),
            });
        }
        self.report_task(_task_id, _actor, _artifacts, _checks, _summary)
    }
    fn cancel_task(
        &self,
        _task_id: &str,
        _actor: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    fn list_tasks(
        &self,
        _project_id: &str,
    ) -> Result<
        Vec<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    >;
    fn inbox(
        &self,
        _agent_id: &str,
        _cursor: u64,
        _limit: u32,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    fn queue(
        &self,
        _agent_id: &str,
        _actor: &str,
        _cursor: u64,
        _limit: u32,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    fn advance_delivery(
        &self,
        _message_id: &str,
        _actor: &str,
        _to: wefton_contracts::proto_vocab::DeliveryState,
        _outcome: Option<&str>,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    /// Routes a message and binds runner recovery to the run that took it.
    fn route_for_run(
        &self,
        message_id: &str,
        actor: &str,
        _run: &RouteRun<'_>,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        self.advance_delivery(
            message_id,
            actor,
            wefton_contracts::proto_vocab::DeliveryState::Routed,
            None,
        )
    }
    fn withdraw_message(
        &self,
        _message_id: &str,
        _actor: &str,
        _reason: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    #[allow(missing_docs)]
    fn retry_message(
        &self,
        _message_id: &str,
        _actor: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "message retry owner unavailable".into(),
            details: Default::default(),
        })
    }
    #[allow(missing_docs)]
    fn settle_uncertain_message(
        &self,
        _message_id: &str,
        _actor: &str,
        _outcome: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "message settle owner unavailable".into(),
            details: Default::default(),
        })
    }
    /// Puts a ROUTED message back to QUEUED after the launch that routed it failed before any runtime saw it.
    fn release_route(
        &self,
        _message_id: &str,
        _actor: &str,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "message route release owner unavailable".into(),
            details: Default::default(),
        })
    }
    fn say_agent(
        &self,
        _request: &crate::messages::SayRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    fn wait_for_events(
        &self,
        _request: &crate::messages::WaitRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
}

pub trait MessageRecovery: Send + Sync {
    fn flush_journal(
        &self,
        _request: &wefton_contracts::platform_recovery_records::RecoveryFlushRequest,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RecoveryFlushResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn settle_message(
        &self,
        _task_id: &str,
    ) -> Result<crate::messages::SettlementResult, wefton_foundation::core_error::WeftonError>;
    fn stage_reply(
        &self,
        _reply: &crate::messages::ReplySettlement,
    ) -> Result<crate::messages::SettlementResult, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "Reply staging is unavailable".into(),
            details: std::collections::BTreeMap::new(),
        })
    }

    /// Persist descriptive read failures alongside a staged reply so recovery
    /// can include their audit obligations when it settles the reply.
    fn stage_reply_read_failures(
        &self,
        _reply: &crate::messages::ReplySettlement,
        _failures: &[&str],
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "Reply read-failure staging is unavailable".into(),
            details: Default::default(),
        })
    }
    /// Stages the bounded display and reads directives from the original answer.
    fn stage_reply_with_text(
        &self,
        reply: &ReplySettlement,
        _whole_reply: &str,
    ) -> Result<SettlementResult, wefton_foundation::core_error::WeftonError> {
        self.stage_reply(reply)
    }

    fn settle_reply(
        &self,
        _reply: &crate::messages::ReplySettlement,
    ) -> Result<crate::messages::SettlementResult, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "Reply settlement is unavailable".to_string(),
            details: std::collections::BTreeMap::from([(
                "reason".to_string(),
                wefton_foundation::core_error::JsonValue::String(
                    "message_recovery_unavailable".to_string(),
                ),
            )]),
        })
    }
    fn finish_dispatch_failure(
        &self,
        _claim: &wefton_contracts::stall_zero::DispatchClaimV1,
        _evidence: wefton_contracts::stall_zero::TurnEndEvidenceV1,
    ) -> Result<wefton_contracts::stall_zero::TurnEndV1, wefton_foundation::core_error::WeftonError>
    {
        Err(crate::stall_zero::unavailable())
    }
    fn settle_dispatch_reply(
        &self,
        _reply: &ReplySettlement,
        _claim: &wefton_contracts::stall_zero::DispatchClaimV1,
        _evidence: wefton_contracts::stall_zero::TurnEndEvidenceV1,
    ) -> Result<wefton_contracts::stall_zero::TurnEndV1, wefton_foundation::core_error::WeftonError>
    {
        Err(crate::stall_zero::unavailable())
    }
    fn reconcile_work(
        &self,
        _request: &wefton_contracts::platform_recovery_records::RecoveryReconcileRequest,
    ) -> Result<
        Vec<wefton_contracts::platform_recovery_records::RecoveryItem>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "Work recovery is unavailable".to_string(),
            details: std::collections::BTreeMap::from([(
                "reason".to_string(),
                wefton_foundation::core_error::JsonValue::String(
                    "message_recovery_unavailable".to_string(),
                ),
            )]),
        })
    }
}

pub struct SayRequest {
    pub agent: String,
    pub text: String,
    pub actor: String,
    pub project_id: Option<String>,
    pub from: Option<String>,
    pub message_type: Option<wefton_contracts::proto_vocab::MessageType>,
    pub request_id: Option<String>,
    pub context: Option<wefton_contracts::proto_vocab::ContextPolicy>,
}

pub struct WaitRequest {
    pub project_id: String,
    pub actor_ref: String,
    pub agent: Option<String>,
    pub for_kinds: String,
    pub since: Option<String>,
    pub timeout_ms: u64,
    pub poll_ms: u64,
}

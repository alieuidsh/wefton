use std::collections::BTreeMap;

use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_review_rules::review_directives::Verdict;

use super::rework_round::ReworkRound;

const LOOP_COLLECTION: &str = "review_fix_loops";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoopEvent {
    ReviewVerdict {
        loop_id: String,
        round: u32,
        review_id: String,
        verdict: wefton_review_rules::review_directives::Verdict,
    },
    CheckFailed {
        loop_id: String,
        round: u32,
        evidence_ref: String,
    },
    DispatchCreated {
        loop_id: String,
        round: u32,
        dispatch_id: String,
    },
    DispatchStartFailed {
        loop_id: String,
        round: u32,
        dispatch_id: String,
    },
    CapacityUnavailable {
        loop_id: String,
        round: u32,
        evidence_ref: String,
    },
    DeadlineExpired {
        loop_id: String,
        round: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoopStatus {
    Open,
    Passed,
    NeedsOwner,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoopEffects {
    pub loop_id: String,
    pub status: crate::review::fix_loop::LoopStatus,
    pub charged: u32,
    pub limit: u32,
    pub next_round: Option<u32>,
    pub takeover: Option<crate::review::fix_loop::TakeoverPair>,
    pub stronger_pair_notice: Option<crate::review::fix_loop::StrongerPairNotice>,
    pub owner_notice: Option<crate::review::fix_loop::OwnerEscalationNotice>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TakeoverPair {
    pub worker: String,
    pub reviewer: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StrongerPairNotice {
    pub task: String,
    pub round: u32,
    pub used: u32,
    pub limit: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerEscalationNotice {
    pub task: String,
    pub reason: String,
    pub used: u32,
    pub limit: u32,
    pub evidence_ref: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReworkRequest {
    pub text: String,
    pub task_id: String,
    pub round: u32,
    pub max_rounds: u32,
    pub reviewer: String,
    pub findings: String,
    pub hops: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReworkLimitNotice {
    pub text: String,
    pub assignee_name: Option<String>,
    pub description: Option<String>,
}

pub fn advance(
    _input: &crate::review::fix_loop::LoopEvent,
    _tx: &dyn wefton_state_ports::store::StorePort,
) -> Result<crate::review::fix_loop::LoopEffects, wefton_foundation::core_error::WeftonError> {
    let loop_id = input_loop_id(_input);
    // The pending row and the send key share this one round number.
    let event_round = event_round(_input);
    let mut result = None;
    _tx.update(LOOP_COLLECTION, loop_id, None, &mut |record| {
        let fields = record.fields.clone();

        let limit = u32_field(&fields, "limit");
        // A reopened cycle measures its round budget from its base, so
        // the new cycle gets a fresh budget instead of inheriting exhaustion.
        let base_round = u32_field(&fields, "base_round");
        let mut charged = u32_field(&fields, "charged");
        let mut status = match status_field(&fields) {
            Ok(status) => status,
            Err(error) => return Err(error),
        };
        let mut next_round = next_round_field(&fields);
        let owner_notice_emitted = bool_field(&fields, "owner_notice_emitted");
        let task = string_field(&fields, "task_id").unwrap_or_else(|| loop_id.to_string());

        let mut dispatched = object_field(&fields, "dispatches");
        let mut verdicts = object_field(&fields, "verdicts");
        let takeover_pair = takeover_field(&fields);

        if status != LoopStatus::Open {
            result = Some(LoopEffects {
                loop_id: loop_id.to_string(),
                status,
                charged,
                limit,
                next_round: None,
                takeover: None,
                stronger_pair_notice: None,
                owner_notice: None,
            });
            return Ok(None);
        }
        let mut checks = object_field(&fields, "check_failures");
        if let LoopEvent::CheckFailed { round, .. } = _input {
            if checks.contains_key(&round.to_string()) {
                result = Some(LoopEffects {
                    loop_id: loop_id.to_string(),
                    status,
                    charged,
                    limit,
                    next_round,
                    takeover: takeover_pair.clone().filter(|_| {
                        next_round.is_some_and(|stored| {
                            ReworkRound::at_stored(stored, base_round, limit).takeover_window()
                        })
                    }),
                    stronger_pair_notice: None,
                    owner_notice: None,
                });
                return Ok(None);
            }
            checks.insert(round.to_string(), JsonValue::Bool(true));
        }

        let mut stronger_pair_notice: Option<StrongerPairNotice> = None;
        let mut owner_notice: Option<OwnerEscalationNotice> = None;

        match _input {
            LoopEvent::DispatchCreated { round, .. } => {
                let key = round.to_string();
                if let std::collections::btree_map::Entry::Vacant(slot) = dispatched.entry(key) {
                    slot.insert(JsonValue::Bool(true));
                    charged += 1;
                    next_round = Some(*round);
                    status = LoopStatus::Open;
                    if ReworkRound::at_stored(*round, base_round, limit).announces_takeover() {
                        stronger_pair_notice = Some(StrongerPairNotice {
                            task: task.clone(),
                            round: *round,
                            used: charged,
                            limit,
                        });
                    }
                }
            }
            LoopEvent::ReviewVerdict {
                round,
                review_id,
                verdict,
                ..
            } => {
                let key = round.to_string();
                match verdict {
                    Verdict::Pass => {
                        if let std::collections::btree_map::Entry::Vacant(slot) =
                            verdicts.entry(key)
                        {
                            let mut entry = BTreeMap::new();
                            entry.insert(
                                "verdict".to_string(),
                                JsonValue::String("pass".to_string()),
                            );
                            entry.insert(
                                "review_id".to_string(),
                                JsonValue::String(review_id.clone()),
                            );
                            slot.insert(JsonValue::Object(entry));
                            status = LoopStatus::Passed;
                            next_round = None;
                        }
                    }
                    Verdict::Fail => {
                        if let std::collections::btree_map::Entry::Vacant(slot) =
                            verdicts.entry(key)
                        {
                            let mut entry = BTreeMap::new();
                            entry.insert(
                                "verdict".to_string(),
                                JsonValue::String("fail".to_string()),
                            );
                            entry.insert(
                                "review_id".to_string(),
                                JsonValue::String(review_id.clone()),
                            );
                            slot.insert(JsonValue::Object(entry));
                            if ReworkRound::at_stored(*round, base_round, limit).budget_remains() {
                                status = LoopStatus::Open;
                                next_round = Some(*round + 1);
                            } else {
                                status = LoopStatus::NeedsOwner;
                                next_round = None;
                                if !owner_notice_emitted {
                                    owner_notice = Some(build_owner_notice(
                                        &task,
                                        "max_rounds_reached",
                                        charged,
                                        limit,
                                        review_id.clone(),
                                    ));
                                }
                            }
                        }
                    }
                }
            }
            LoopEvent::CapacityUnavailable { evidence_ref, .. } => {
                status = LoopStatus::NeedsOwner;
                next_round = None;
                if !owner_notice_emitted {
                    owner_notice = Some(build_owner_notice(
                        &task,
                        "capacity_unavailable",
                        charged,
                        limit,
                        evidence_ref.clone(),
                    ));
                }
            }
            LoopEvent::DispatchStartFailed { dispatch_id, .. } => {
                status = LoopStatus::NeedsOwner;
                next_round = None;
                if !owner_notice_emitted {
                    owner_notice = Some(build_owner_notice(
                        &task,
                        "dispatch_start_failed",
                        charged,
                        limit,
                        dispatch_id.clone(),
                    ));
                }
            }
            LoopEvent::DeadlineExpired { round, .. } => {
                status = LoopStatus::NeedsOwner;
                next_round = None;
                if !owner_notice_emitted {
                    owner_notice = Some(build_owner_notice(
                        &task,
                        "deadline_expired",
                        charged,
                        limit,
                        round.to_string(),
                    ));
                }
            }
            LoopEvent::CheckFailed {
                round,
                evidence_ref,
                ..
            } => {
                if ReworkRound::at_stored(*round, base_round, limit).budget_remains() {
                    status = LoopStatus::Open;
                    next_round = Some(*round + 1);
                } else {
                    status = LoopStatus::NeedsOwner;
                    next_round = None;
                    if !owner_notice_emitted {
                        owner_notice = Some(build_owner_notice(
                            &task,
                            "check_failed",
                            charged,
                            limit,
                            evidence_ref.clone(),
                        ));
                    }
                }
            }
        }

        let takeover = takeover_pair.clone().filter(|_| {
            next_round.is_some_and(|stored| {
                ReworkRound::at_stored(stored, base_round, limit).takeover_window()
            })
        });

        let effects = LoopEffects {
            loop_id: loop_id.to_string(),
            status: status.clone(),
            charged,
            limit,
            next_round,
            takeover,
            stronger_pair_notice,
            owner_notice: owner_notice.clone(),
        };

        let mut new_fields = fields;
        new_fields.insert(
            "limit".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(limit as u64)),
        );
        new_fields.insert(
            "charged".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(charged as u64)),
        );
        new_fields.insert(
            "status".to_string(),
            JsonValue::String(status_str(&status).to_string()),
        );
        new_fields.insert(
            "next_round".to_string(),
            match next_round {
                Some(n) => JsonValue::Number(JsonNumber::Unsigned(n as u64)),
                None => JsonValue::Null,
            },
        );
        if let Some(notice) = &owner_notice {
            // Kept until the send succeeds, also across a restart.
            new_fields.insert(
                "owner_notice_pending".to_string(),
                JsonValue::Object(BTreeMap::from([
                    (
                        "reason".to_string(),
                        JsonValue::String(notice.reason.clone()),
                    ),
                    (
                        "used".to_string(),
                        JsonValue::Number(JsonNumber::Unsigned(notice.used.into())),
                    ),
                    (
                        "limit".to_string(),
                        JsonValue::Number(JsonNumber::Unsigned(notice.limit.into())),
                    ),
                    (
                        "evidence".to_string(),
                        JsonValue::String(notice.evidence_ref.clone()),
                    ),
                    (
                        "round".to_string(),
                        JsonValue::Number(JsonNumber::Unsigned(event_round.into())),
                    ),
                ])),
            );
        }
        new_fields.insert("task_id".to_string(), JsonValue::String(task));
        new_fields.insert(
            "owner_notice_emitted".to_string(),
            JsonValue::Bool(owner_notice_emitted || owner_notice.is_some()),
        );
        new_fields.insert("dispatches".to_string(), JsonValue::Object(dispatched));
        new_fields.insert("verdicts".to_string(), JsonValue::Object(verdicts));
        new_fields.insert("check_failures".to_string(), JsonValue::Object(checks));
        new_fields.insert(
            "takeover".to_string(),
            match &takeover_pair {
                Some(pair) => {
                    let mut entry = BTreeMap::new();
                    entry.insert("worker".to_string(), JsonValue::String(pair.worker.clone()));
                    entry.insert(
                        "reviewer".to_string(),
                        JsonValue::String(pair.reviewer.clone()),
                    );
                    JsonValue::Object(entry)
                }
                None => JsonValue::Null,
            },
        );

        record.fields = new_fields;
        result = Some(effects);
        Ok(Some(record.clone()))
    })?;
    result.ok_or_else(|| loop_not_found(loop_id))
}

pub fn select_takeover_pair(
    _task_id: &str,
    _agents: &dyn wefton_feature_ports::agents::AgentService,
    _models: &dyn wefton_feature_ports::models::ModelService,
) -> Result<Option<crate::review::fix_loop::TakeoverPair>, wefton_foundation::core_error::WeftonError>
{
    let roster = _agents.roster(_task_id)?;
    if roster.is_empty() {
        return Ok(None);
    }

    Ok(None)
}

/// A rework ask. `_round` is the number in this cycle, never the global
/// next to the per-cycle limit. `_leader_base` is the set limit when the
/// leader opened this round past it, shown as `4 of 3, by the leader`.
pub fn rework_request(
    _task_id: &str,
    _round: u32,
    _max_rounds: u32,
    _reviewer: &str,
    _findings: &str,
    _leader_base: Option<u32>,
) -> crate::review::fix_loop::ReworkRequest {
    let findings = neutralize_findings(_findings);
    let round_line = match _leader_base.filter(|base| *base != _max_rounds) {
        Some(base) => {
            format!("round {_round} of {base}, by the leader / 第 {_round}/{base} 輪，領導者加開")
        }
        None => format!("round {_round}/{_max_rounds}"),
    };
    use wefton_feature_ports::messages::WORKER_REPORT_TIP_FIELD;
    let (report, report_zh) = (
        "write this line, on its own line, as the last line of your reply",
        "把這一行單獨寫在回覆的最後一行",
    );
    let text = format!(
        "rework QUESTION for task {_task_id}, {round_line}, reviewer {_reviewer}\n\
        When the repair is committed, {report}: `TASK_REPORT {_task_id}: COMPLETE{WORKER_REPORT_TIP_FIELD} <one sentence>`.\n\
        修好並提交後，{report_zh}：`TASK_REPORT {_task_id}: COMPLETE{WORKER_REPORT_TIP_FIELD} <一句話>`。\n\
        findings:\n{findings}\n\
        runner-check failures and review FAILs share this rework budget."
    );
    crate::review::fix_loop::ReworkRequest {
        text,
        task_id: _task_id.to_string(),
        round: _round,
        max_rounds: _max_rounds,
        reviewer: _reviewer.to_string(),
        findings,
        hops: 0,
    }
}

pub fn rework_limit_notice(
    _task: &wefton_foundation::core_error::JsonValue,
    _worker: &wefton_foundation::core_error::JsonValue,
    _max_rounds: u32,
    _findings: &str,
) -> crate::review::fix_loop::ReworkLimitNotice {
    let held = wefton_foundation::redact::held_value_registry();
    let plain = |raw: &str| {
        wefton_contracts::outside_text::OutsideText::new(raw).plain_for_person(
            &held,
            wefton_contracts::outside_text::PersonStyle::OneLine,
            512,
        )
    };
    let description = task_description(_task).map(|d| plain(&d));
    let assignee_name = worker_name(_worker).map(|n| plain(&n));
    let title = description.as_deref().unwrap_or("untitled task");
    let task_id = task_id_of(_task).unwrap_or_default();
    let findings = neutralize_findings(_findings);

    let text = match &description {
        None => format!(
            "unknown / untitled task — task {task_id}: rework limit of {_max_rounds} round(s) reached\nfindings: {findings}"
        ),
        Some(_desc) => {
            let assignee = assignee_name.as_deref().unwrap_or("unknown");
            format!(
                "{assignee} / {title}\ntask {task_id}\nrework limit of {_max_rounds} round(s) reached\nfindings: {findings}"
            )
        }
    };

    crate::review::fix_loop::ReworkLimitNotice {
        text,
        assignee_name,
        description,
    }
}

pub fn retained_configured_max_rounds() -> u32 {
    20
}

pub fn capacity_wait_ms() -> u64 {
    1_800_000
}

pub fn repair_report_deadline_ms() -> u64 {
    7_200_000
}

pub fn round_verdict_deadline_ms() -> u64 {
    172_800_000
}

fn input_loop_id(input: &crate::review::fix_loop::LoopEvent) -> &str {
    match input {
        LoopEvent::ReviewVerdict { loop_id, .. }
        | LoopEvent::CheckFailed { loop_id, .. }
        | LoopEvent::DispatchCreated { loop_id, .. }
        | LoopEvent::DispatchStartFailed { loop_id, .. }
        | LoopEvent::CapacityUnavailable { loop_id, .. }
        | LoopEvent::DeadlineExpired { loop_id, .. } => loop_id.as_str(),
    }
}

fn event_round(input: &crate::review::fix_loop::LoopEvent) -> u32 {
    match input {
        LoopEvent::ReviewVerdict { round, .. }
        | LoopEvent::CheckFailed { round, .. }
        | LoopEvent::DispatchCreated { round, .. }
        | LoopEvent::DispatchStartFailed { round, .. }
        | LoopEvent::CapacityUnavailable { round, .. }
        | LoopEvent::DeadlineExpired { round, .. } => *round,
    }
}

pub(crate) fn u32_field(fields: &BTreeMap<String, JsonValue>, key: &str) -> u32 {
    match fields.get(key) {
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => u32::try_from(*n).unwrap_or(0),
        _ => 0,
    }
}

pub(crate) fn bool_field(fields: &BTreeMap<String, JsonValue>, key: &str) -> bool {
    matches!(fields.get(key), Some(JsonValue::Bool(b)) if *b)
}

pub(crate) fn string_field(fields: &BTreeMap<String, JsonValue>, key: &str) -> Option<String> {
    match fields.get(key) {
        Some(JsonValue::String(s)) => Some(s.clone()),
        _ => None,
    }
}

pub(crate) fn object_field(
    fields: &BTreeMap<String, JsonValue>,
    key: &str,
) -> BTreeMap<String, JsonValue> {
    match fields.get(key) {
        Some(JsonValue::Object(map)) => map.clone(),
        _ => BTreeMap::new(),
    }
}

pub(crate) fn next_round_field(fields: &BTreeMap<String, JsonValue>) -> Option<u32> {
    match fields.get("next_round") {
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => u32::try_from(*n).ok(),
        _ => None,
    }
}

pub(crate) fn status_field(
    fields: &BTreeMap<String, JsonValue>,
) -> Result<LoopStatus, WeftonError> {
    match string_field(fields, "status").as_deref() {
        Some("open") => Ok(LoopStatus::Open),
        Some("passed") => Ok(LoopStatus::Passed),
        Some("needs_owner") | Some("needs-owner") => Ok(LoopStatus::NeedsOwner),
        _ => Err(unknown_status_error(fields)),
    }
}

pub(crate) fn unknown_status_error(fields: &BTreeMap<String, JsonValue>) -> WeftonError {
    let raw = match fields.get("status") {
        Some(JsonValue::String(_)) => "<unrecognized>".to_string(),
        Some(_) => "<non-string>".to_string(),
        None => "<missing>".to_string(),
    };
    WeftonError {
        code: ErrorCode::IntegrityFailure,
        message: format!(
            "stored fix loop status is missing or unrecognized: {raw} / 儲存的修復循環狀態缺失或無法辨識：{raw}"
        ),
        details: BTreeMap::from([
            (
                "reason".to_string(),
                JsonValue::String("review_loop_status_unknown".to_string()),
            ),
            ("status".to_string(), JsonValue::String(raw)),
        ]),
    }
}

fn status_str(status: &LoopStatus) -> &str {
    match status {
        LoopStatus::Open => "open",
        LoopStatus::Passed => "passed",
        LoopStatus::NeedsOwner => "needs_owner",
    }
}

fn takeover_field(fields: &BTreeMap<String, JsonValue>) -> Option<TakeoverPair> {
    let Some(JsonValue::Object(map)) = fields.get("takeover") else {
        return None;
    };
    let worker = map.get("worker").and_then(json_string).unwrap_or_default();
    let reviewer = map
        .get("reviewer")
        .and_then(json_string)
        .unwrap_or_default();
    Some(TakeoverPair { worker, reviewer })
}

pub(crate) fn json_string(value: &JsonValue) -> Option<String> {
    match value {
        JsonValue::String(s) => Some(s.clone()),
        _ => None,
    }
}

pub(crate) fn build_owner_notice(
    task: &str,
    reason: &str,
    used: u32,
    limit: u32,
    evidence_ref: String,
) -> OwnerEscalationNotice {
    OwnerEscalationNotice {
        task: task.to_string(),
        reason: reason.to_string(),
        used,
        limit,
        evidence_ref,
    }
}

fn loop_not_found(loop_id: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::NotFound,
        message: format!("fix loop {loop_id} not found"),
        details: BTreeMap::new(),
    }
}

fn task_description(task: &wefton_foundation::core_error::JsonValue) -> Option<String> {
    let raw = string_field_of(task, "rootDescription")
        .or_else(|| string_field_of(task, "description"))?;
    if raw.is_empty() {
        return None;
    }
    let collapsed = collapse_whitespace(raw.lines().next().unwrap_or(""));
    if collapsed.is_empty() {
        return None;
    }
    if collapsed.chars().count() > 80 {
        Some(collapsed.chars().take(79).collect::<String>() + "\u{2026}")
    } else {
        Some(collapsed)
    }
}

fn task_id_of(task: &wefton_foundation::core_error::JsonValue) -> Option<String> {
    string_field_of(task, "id")
}

fn worker_name(worker: &wefton_foundation::core_error::JsonValue) -> Option<String> {
    string_field_of(worker, "name")
}

fn string_field_of(value: &wefton_foundation::core_error::JsonValue, key: &str) -> Option<String> {
    match value {
        wefton_foundation::core_error::JsonValue::Object(map) => map.get(key).and_then(json_string),
        _ => None,
    }
}

fn collapse_whitespace(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<&str>>().join(" ")
}

fn neutralize_findings(findings: &str) -> String {
    let held = wefton_foundation::redact::held_value_registry();
    let scrubbed = wefton_foundation::redact::scrub_secrets(findings, &held);
    let normalized = wefton_contracts::outside_text::escape_control_chars_multiline(&scrubbed);
    let mut out = String::new();
    for (index, line) in normalized.split('\n').enumerate() {
        if index > 0 {
            out.push('\n');
        }
        if wefton_contracts::outside_text::is_directive_or_fence_line(line) {
            out.push_str("> ");
        }
        out.push_str(line);
    }
    out
}

#[cfg(test)]
mod pm1_texts_tests {
    #[test]
    fn rework_report_uses_the_host_completion_form() {
        let text = super::rework_request(
            "task_0123456789abcdef0123456789abcdef",
            1,
            3,
            "rev",
            "x",
            None,
        )
        .text;
        assert!(text.contains("task_0123456789abcdef0123456789abcdef"));
        assert!(text.contains("TASK_REPORT task_0123456789abcdef0123456789abcdef: COMPLETE"));
        assert_eq!(text.contains("tip=<commit>"), cfg!(windows));
        assert!(!text.contains("TASK_REPORT: <summary>"));
    }

    #[test]
    fn neutralize_findings_handles_all_directives_fences_controls_and_secrets() {
        let secret = concat!("s", "k-", "0123456789abcdefghijklmnopqrstuvwxyz012345");
        let raw = format!("DISPATCH: s\nRETURN: x\n```\nctrl=\x1b[2J\nsecret={secret}");
        let req = super::rework_request("t", 1, 3, "rev", &raw, None);
        assert!(req.findings.contains("> DISPATCH: s"), "{}", req.findings);
        assert!(req.findings.contains("> RETURN: x"), "{}", req.findings);
        assert!(req.findings.contains("> ```"), "{}", req.findings);
        assert!(!req.findings.contains('\x1b'), "{}", req.findings);
        assert!(req.findings.contains("\\x1b[2J"), "{}", req.findings);
        assert!(!req.findings.contains(secret), "{}", req.findings);
    }
}

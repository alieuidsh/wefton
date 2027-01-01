//! A turn ended by a time limit: what the leader is told, and the one time the
//! turn goes on by itself.

use std::collections::BTreeMap;

use wefton_contracts::proto_envelope::EnvelopeInput;
use wefton_contracts::proto_vocab::{ContextPolicy, MessageType};
use wefton_contracts::turn_contract::{
    CleanupStatus, TurnRequest, TurnResult, TurnStatus, TurnTimeouts,
};
use wefton_feature_ports::messages::MessageService;
use wefton_foundation::core_error::{JsonValue, WeftonError};

const CONTINUED: &str = "turn_limit_continue";
pub(super) const REVIEW_WITHOUT_WORK: &str = "review_turn_limit";

/// What is known about the limit that ended a turn.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct LimitEnd {
    reason: String,
    limit_ms: u64,
    ran_ms: u64,
    silence: Option<(u64, bool)>,
    /// Kind of tool, age, whether it went on behind the agent.
    running: Vec<(String, u64, bool)>,
    stopped: bool,
    pub(super) reviewer: bool,
}

pub(super) type LimitObservation = (u64, Option<(u64, bool)>, Vec<(String, u64, bool)>);

impl LimitEnd {
    pub(super) fn observation(&self) -> LimitObservation {
        (self.limit_ms, self.silence, self.running.clone())
    }

    pub(super) fn from_observation(
        result: &TurnResult,
        reviewer: bool,
        (limit_ms, silence, running): LimitObservation,
    ) -> Option<Self> {
        Some(Self {
            reason: result.reason.clone()?,
            limit_ms,
            ran_ms: result.duration_ms,
            silence,
            running,
            stopped: result.cleanup == CleanupStatus::VerifiedStopped,
            reviewer,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Next {
    GoesOn,
    TwiceInARow,
    NotContinued,
    ReviewLimit,
}

/// The limit that ended this turn, if one did.
pub(super) fn ended_by(
    result: &Result<TurnResult, WeftonError>,
    timeouts: &TurnTimeouts,
    turn_limits: &wefton_policy_rules::policy_limits::SessionTurnLimits,
    seen: Option<super::turn_signs::AtLimit>,
    silence: Option<wefton_session_rules::turn_supervisor::Silence>,
    reviewer: bool,
) -> Option<LimitEnd> {
    let result = result.as_ref().ok()?;
    if result.status != TurnStatus::TimedOut {
        return None;
    }
    let reason = result.reason.clone()?;
    let limit_ms = match reason.as_str() {
        "timeout_tool" => timeouts.tool_ms,
        "timeout_idle" => timeouts.idle_ms,
        "timeout_first_event" => timeouts.first_event_ms,
        "timeout_total" | "timeout" | "Timeout" => timeouts.total_ms,
        "max_turn_time" => turn_limits.max_turn_ms.unwrap_or(timeouts.total_ms),
        "timeout_stall" => turn_limits.stall_ms.unwrap_or_default(),
        _ => return None,
    };
    Some(LimitEnd {
        running: seen
            .filter(|seen| seen.reason == reason)
            .map(|seen| seen.running)
            .unwrap_or_default(),
        reason,
        limit_ms,
        ran_ms: result.duration_ms,
        silence: silence.map(|seen| (seen.awake_ms, seen.since_prompt)),
        stopped: result.cleanup == CleanupStatus::VerifiedStopped,
        reviewer,
    })
}

pub(super) fn unanswered_review_limit(result: &TurnResult) -> Option<&'static str> {
    if result.status != TurnStatus::TimedOut || result.cleanup != CleanupStatus::VerifiedStopped {
        return None;
    }
    match result.reason.as_deref() {
        Some(
            "timeout_idle"
            | "timeout_first_event"
            | "timeout_tool"
            | "timeout_stall"
            | "timeout_total"
            | "max_turn_time"
            | "timeout"
            | "Timeout",
        ) => Some(REVIEW_WITHOUT_WORK),
        _ => None,
    }
}

fn minutes(ms: u64) -> u64 {
    ms.div_ceil(60_000)
}

fn duration(ms: u64) -> (String, String) {
    let min = ms / 60_000;
    let seconds = (ms / 1000) % 60;
    let fraction = ms % 1000;
    match (min, seconds, fraction) {
        (0, 0, ms) => (format!("{ms} ms"), format!("{ms} 毫秒")),
        (0, s, 0) => (format!("{s} s"), format!("{s} 秒")),
        (0, s, ms) => (format!("{s}.{ms:03} s"), format!("{s}.{ms:03} 秒")),
        (m, 0, 0) => (format!("{m} min"), format!("{m} 分鐘")),
        (m, s, 0) => (format!("{m} min {s} s"), format!("{m} 分 {s} 秒")),
        (m, s, ms) => (
            format!("{m} min {s}.{ms:03} s"),
            format!("{m} 分 {s}.{ms:03} 秒"),
        ),
    }
}

pub(super) fn notice_text(
    end: &LimitEnd,
    next: Next,
    agent: &str,
    changed: usize,
    project: &str,
    refusals: &[wefton_contracts::turn_contract::TurnRefusal],
) -> String {
    let (limit, limit_zh) = duration(end.limit_ms);
    let (which, which_zh) = match end.reason.as_str() {
        "timeout_tool" => (
            format!("the time limit of a tool ({limit} with nothing else happening)"),
            format!("工具的時間上限（{limit_zh}內沒有任何其他動靜）"),
        ),
        "timeout_idle" => (
            format!("the limit on silence ({limit})"),
            format!("靜默上限（{limit_zh}）"),
        ),
        "timeout_first_event" => (
            format!("the limit for the first sign of activity ({limit})"),
            format!("首次活動上限（{limit_zh}）"),
        ),
        "timeout_stall" => ("the stall limit".into(), "停滯上限".into()),
        _ => (
            format!("the limit of one turn in all ({limit})"),
            format!("單一回合總時間上限（{limit_zh}）"),
        ),
    };
    let list = |background_zh: &str, running_zh: &str, of: &str| {
        end.running
            .iter()
            .map(|(label, age, background)| {
                let place = if *background {
                    background_zh
                } else {
                    running_zh
                };
                format!("{label} {} {of}{place}", minutes(*age))
            })
            .collect::<Vec<_>>()
    };
    let running = list(" (in the background)", "", "min");
    let running_zh = list("（背景）", "", "分鐘");
    let (running, running_zh) = if running.is_empty() {
        ("no tool".to_string(), "沒有工具".to_string())
    } else {
        (running.join(", "), running_zh.join("、"))
    };
    let (silence, silence_zh) = match (&end.silence, end.reason.as_str()) {
        (
            Some((awake_ms, since_prompt)),
            "timeout_idle" | "timeout_first_event" | "timeout_tool",
        ) => {
            let (en, zh) = duration(*awake_ms);
            let (since, since_zh) = if *since_prompt {
                ("prompt hand-over", "提示交付")
            } else {
                ("the last activity of this turn", "本回合最後一次活動")
            };
            (
                format!(" Silent for {en} awake time since {since}."),
                format!(" 自{since_zh}起靜默 {zh}（清醒時間）。"),
            )
        }
        _ => (String::new(), String::new()),
    };
    let (then, then_zh) = match next {
        Next::GoesOn => (
            "The turn goes on by itself once in the same session.",
            "回合會在同一工作階段自動接續一次。",
        ),
        Next::TwiceInARow => (
            "This happened twice in a row, so it is not continued again: split the work or find the command that hangs, then send it again.",
            "連續兩次如此，不再自動接續：請拆分工作或找出卡住的指令後重新派工。",
        ),
        Next::ReviewLimit => (
            "The runner allows one automatic retry for a review stopped without work or an answer.",
            "審查若中止且尚無工作或回覆，執行器最多自動重試一次。",
        ),
        Next::NotContinued => (
            "It is not continued by itself: send the work again when ready.",
            "不會自動接續：準備好後請重新派工。",
        ),
    };
    let (ran, ran_zh) = duration(end.ran_ms);
    let inspect = wefton_foundation::next_command::PrintedCommand::wefton(&["runner", "status"])
        .flag("project", project)
        .arg("--json");
    let body = format!(
        "{agent}: the turn was ended by {which} after {ran}.{silence} Running then: {running}. The work is kept in its worktree ({changed} changed file(s)). {then} Inspect with: {inspect} / {agent}：回合在 {ran_zh} 後因{which_zh}結束。{silence_zh}當時執行中：{running_zh}。工作保留在其工作目錄（{changed} 個變更檔案）。{then_zh}"
    );
    // A turn the limit ended tells its refusals first, in the one
    // sentence every end of a turn carries.
    match wefton_contracts::turn_contract::refusals_notice_sentence(
        wefton_contracts::turn_contract::TurnEndKind::TimedOut,
        refusals,
        project,
    ) {
        Some(sentence) => format!("{sentence} {body}"),
        None => body,
    }
}

fn request_row_body(
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    agent: &str,
    message_id: &str,
) -> Result<BTreeMap<String, JsonValue>, WeftonError> {
    let row = super::host_context::read_message(store, project, agent, message_id)?;
    Ok(match row.and_then(|mut row| row.fields.remove("body")) {
        Some(JsonValue::Object(body)) => body,
        _ => BTreeMap::new(),
    })
}

fn marked(body: &BTreeMap<String, JsonValue>) -> bool {
    matches!(body.get("kind"), Some(JsonValue::String(kind)) if kind == CONTINUED)
}

/// Sends the agent on once after the time limit of a tool, and says what
/// happens next. The request that did so is marked, so a turn ended the same
/// way again is not continued.
pub(super) fn go_on(
    coordinator: &super::SessionCoordinator,
    key: &crate::turn_admission::TurnAdmissionKey,
    turn: &TurnRequest,
    end: &LimitEnd,
    sender: Option<(String, Option<String>)>,
) -> Result<Next, WeftonError> {
    if end.reason != "timeout_tool" || !end.stopped || coordinator.native_standalone {
        return Ok(Next::NotContinued);
    }
    let send = || -> Result<Next, WeftonError> {
        let store = coordinator._store.project_store(&key.project_id)?;
        let body_of = |id: &str| request_row_body(store, &key.project_id, &key.agent_id, id);
        // A replay may find a prompt member only in the archive.
        // The mark counts on any message of the turn: other mail may lead it.
        for id in &turn.prompt_member_ids {
            if marked(&body_of(id)?) {
                return Ok(Next::TwiceInARow);
            }
        }
        let original = body_of(&turn.message_id)?;
        if marked(&original) {
            return Ok(Next::TwiceInARow);
        }
        let Some((sender, task_id)) = sender.clone() else {
            return Ok(Next::NotContinued);
        };
        let text = "Your turn was ended by the time limit of a tool; go on. Your work is kept: look at the worktree first, and do not start a command that may hang without a time limit of its own. / 你的回合因工具時間上限而結束；請繼續。工作已保留：先查看工作目錄，可能卡住的指令請自行加上時限。";
        let mut body = BTreeMap::from([
            ("kind".to_string(), JsonValue::String(CONTINUED.into())),
            ("text".to_string(), JsonValue::String(text.into())),
        ]);
        // A message about a task is taken only with the task's current epoch.
        for name in ["ownerEpoch", "task"] {
            if let Some(value) = original.get(name) {
                body.insert(name.to_string(), value.clone());
            }
        }
        let id = format!("limit-continue:{}", turn.message_id);
        coordinator._services.send(&EnvelopeInput {
            project_id: key.project_id.clone(),
            from: sender,
            to: key.agent_id.clone(),
            message_type: MessageType::Question,
            body,
            message_id: Some(format!(
                "msg_{}",
                &wefton_foundation::sha256_hex(id.as_bytes())[..32]
            )),
            idempotency_key: id,
            task_id,
            thread_id: None,
            correlation_id: Some(turn.message_id.clone()),
            priority: None,
            response_required: Some(true),
            context_policy: Some(ContextPolicy::Continue),
        })?;
        Ok(Next::GoesOn)
    };
    send()
}

#[cfg(test)]
/// Pins which timeout reason names the silence limit vs the first-event limit in both languages.
mod notice_words_tests {
    use super::*;

    fn end(reason: &str, limit_ms: u64, ran_ms: u64) -> LimitEnd {
        LimitEnd {
            reason: reason.into(),
            limit_ms,
            ran_ms,
            silence: None,
            running: vec![],
            stopped: true,
            reviewer: false,
        }
    }

    #[test]
    fn archived_prompt_member_still_marks_the_tool_limit_continuation() {
        use wefton_state_ports::store::{InsertRecord, StorePort};
        let store = crate::session_command::turn_context::tests::FakeStore::default();
        store
            .insert(
                "messages-archive",
                &InsertRecord {
                    id: "continued".into(),
                    fields: [
                        ("project_id".into(), JsonValue::String("p".into())),
                        ("to".into(), JsonValue::String("agent:worker".into())),
                        (
                            "body".into(),
                            JsonValue::Object(
                                [("kind".into(), JsonValue::String(CONTINUED.into()))].into(),
                            ),
                        ),
                    ]
                    .into(),
                },
            )
            .unwrap();
        let continued = |agent| marked(&request_row_body(&store, "p", agent, "continued").unwrap());
        assert!(continued("worker"));
        assert!(!continued("other"));
    }

    #[test]
    fn tool_limit_notice_lists_running_tools_and_background_work() {
        let mut limit = end("timeout_tool", 120_000, 180_000);
        limit.running = vec![
            ("build".into(), 120_000, true),
            ("check".into(), 30_000, false),
        ];
        let text = notice_text(&limit, Next::GoesOn, "seat", 0, "project", &[]);
        assert!(
            text.contains("Running then: build 2 min (in the background), check 1 min."),
            "{text}"
        );
        assert!(
            text.contains("當時執行中：build 2 分鐘（背景）、check 1 分鐘。"),
            "{text}"
        );
    }

    #[test]
    fn a_first_event_end_names_the_first_event_limit() {
        let text = notice_text(
            &end("timeout_first_event", 120_000, 180_000),
            Next::NotContinued,
            "seat",
            0,
            "project",
            &[],
        );
        assert!(
            text.contains("the limit for the first sign of activity (2 min)"),
            "{text}"
        );
        assert!(text.contains("after 3 min"), "{text}");
        assert!(text.contains("首次活動上限（2 分鐘）"), "{text}");
    }

    #[test]
    fn an_idle_end_names_the_silence_limit() {
        let text = notice_text(
            &end("timeout_idle", 600_000, 660_000),
            Next::NotContinued,
            "seat",
            0,
            "project",
            &[],
        );
        assert!(text.contains("the limit on silence (10 min)"), "{text}");
        assert!(text.contains("靜默上限（10 分鐘）"), "{text}");
    }
}

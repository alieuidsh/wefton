//! The cause through the host: every assertion below reads what the
//! host settled (the answer in the terminal notice) and the hold it set,
//! never a transport's result. Each turn is shaped as a vendor's
//! transport would shape it — typed class, masked detail, windows — with
//! a task and an answer holding poison words beside another real cause.
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use wefton_contracts::turn_contract as tc;
use wefton_contracts::vendor_fault::QuotaWindowSample;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

use crate::r8_run_host::{reason, rig, run_rows, step_request, text_field};

const POISON_TASK: &str = "handle the case where the user is not signed in, \
    the usage limit reached banner shows, and Retry-After: 86400 is set";
const POISON_ANSWER: &str = "draft: the user is not signed in; usage limit \
    reached; Retry-After: 86400";

fn failed(
    class: Option<tc::FailureClass>,
    detail: Option<&str>,
    reason: Option<&str>,
    reply: Option<&str>,
) -> tc::TurnResult {
    failed_with_windows(class, detail, reason, reply, Vec::new())
}

fn failed_with_windows(
    class: Option<tc::FailureClass>,
    detail: Option<&str>,
    reason: Option<&str>,
    reply: Option<&str>,
    quota_windows: Vec<QuotaWindowSample>,
) -> tc::TurnResult {
    tc::TurnResult {
        failure_class: class,
        failure_detail: detail.map(str::to_owned),
        failure_retry_after_ms: None,
        quota_windows,
        refusals: Vec::new(),
        ok: false,
        status: tc::TurnStatus::Failed,
        reply: reply.map(str::to_owned),
        reason: reason.map(str::to_owned),
        turn_id: "turn-scripted".into(),
        runtime_session_id: "fixture-runtime-session".into(),
        request_message_ids: vec!["m1".into()],
        addressed_message_ids: Vec::new(),
        duration_ms: 1,
        exit_code: Some(1),
        os_error_code: None,
        cleanup: tc::CleanupStatus::VerifiedStopped,
        usage: None,
    }
}

fn window(
    limit_id: &str,
    window: &str,
    model_scope: Option<&str>,
    used_percent: f64,
    resets_at: Option<SystemTime>,
    observed_at: SystemTime,
) -> QuotaWindowSample {
    QuotaWindowSample {
        limit_id: limit_id.into(),
        window: window.into(),
        model_scope: model_scope.map(str::to_owned),
        used_percent: Some(used_percent),
        resets_at,
        observed_at,
    }
}

fn notice_text(rig: &crate::r8_run_host::Rig) -> String {
    rig.sent_envelopes()
        .into_iter()
        .find_map(|envelope| match envelope.body.get("text") {
            Some(JsonValue::String(text)) if envelope.body.contains_key("failure_details") => {
                Some(text.clone())
            }
            _ => None,
        })
        .expect("one terminal notice reaches the leader")
}

fn failure_class(rig: &crate::r8_run_host::Rig) -> String {
    text_field(&run_rows(rig)["native-rpc"], "failure_class").to_owned()
}

fn inferred(rig: &crate::r8_run_host::Rig) -> bool {
    match run_rows(rig)["native-rpc"].fields.get("inferred") {
        Some(JsonValue::Bool(value)) => *value,
        other => panic!("field inferred is not a bool: {other:?}"),
    }
}

fn holds(
    rig: &crate::r8_run_host::Rig,
    now_ms: u64,
) -> Vec<wefton_usage::runtime_holds::RuntimeHold> {
    wefton_usage::runtime_holds::peek_all(&rig.state.global, now_ms).unwrap()
}

#[test]
fn acp_unknown_stop_keeps_whole_100k_answer_when_evidence_is_unavailable() {
    use wefton_state_ports::store::StorePort;
    let rig = rig();
    rig.set_sender("human:test");
    let answer = "x".repeat(100 * 1024);
    rig.script_turn(failed(None, None, Some("frobnicate"), Some(&answer)));
    let _ = rig.session.run_host(&step_request("human:test"));
    let rows = rig.state.project.list_page("turn-intents", "", 2).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].fields.get("reply"),
        Some(&JsonValue::String(answer))
    );
    assert!(
        rig.settled().is_empty(),
        "wait for evidence before settling"
    );
}

#[test]
fn acp_unknown_stop_shows_the_whole_answer_then_one_sentence_per_language() {
    let rig = rig();
    rig.set_sender("human:test");
    let answer = "x".repeat(12 * 1024);
    rig.script_turn(failed(None, None, Some("frobnicate"), Some(&answer)));
    let _ = rig.session.run_host(&step_request("human:test"));
    assert_eq!(failure_class(&rig), "unknown");
    assert_eq!(rig.settled()[0].reply, answer);
    let text = notice_text(&rig);
    assert!(text.contains(&answer));
    assert_eq!(
        text.matches("The vendor ended this answer early: frobnicate")
            .count(),
        1
    );
    assert_eq!(
        text.matches("執行環境提早結束此回覆：frobnicate").count(),
        1
    );
}
/// Codex: a typed model stop beside poison words in the task and answer.
#[test]
fn failure_codex_model_poison_ignored() {
    let rig = rig();
    rig.set_sender("human:test");
    rig.set_prompt_text(POISON_TASK);
    rig.script_turn(failed(
        Some(tc::FailureClass::ModelNotFound),
        Some("model_not_found"),
        Some("model_not_found"),
        Some(POISON_ANSWER),
    ));
    assert!(rig.session.run_host(&step_request("human:test")).is_err());
    assert_eq!(failure_class(&rig), "model_not_found");
    assert!(holds(&rig, 0).is_empty());
    assert_eq!(rig.settled()[0].reply, POISON_ANSWER);
    let text = notice_text(&rig);
    assert!(text.contains(POISON_ANSWER));
    assert!(text.contains("The vendor ended this answer early: model_not_found"));
}

/// Muse: a typed rate stop beside poison words in the task and answer.
/// The words' Retry-After never dates the hold.
#[test]
fn failure_muse_rate_poison_ignored() {
    let rig = rig();
    rig.set_sender("human:test");
    rig.set_prompt_text(POISON_TASK);
    rig.script_turn(failed(
        Some(tc::FailureClass::RateLimited),
        Some("rate limit exceeded while ***"),
        Some("RateLimited"),
        Some(POISON_ANSWER),
    ));
    assert!(rig.session.run_host(&step_request("human:test")).is_err());
    assert_eq!(failure_class(&rig), "rate_limited");
    let held = holds(&rig, 0);
    assert_eq!(held.len(), 1);
    match &held[0].kind {
        wefton_usage::runtime_holds::HoldKind::Rate {
            next_eligible,
            retry_after,
            ..
        } => {
            assert!(*next_eligible <= 2000, "{next_eligible}");
            assert_eq!(*retry_after, None);
        }
        kind => panic!("rate hold expected, got {kind:?}"),
    }
    assert_eq!(rig.settled()[0].reply, POISON_ANSWER);
    let text = notice_text(&rig);
    assert!(text.contains(POISON_ANSWER));
}

/// agy: inferred model words beside poison words in the task and answer.
#[test]
fn failure_agy_model_poison_ignored() {
    let rig = rig();
    rig.set_sender("human:test");
    rig.set_prompt_text(POISON_TASK);
    rig.script_turn(failed(
        None,
        Some("unknown model 'gemini-x'"),
        Some("ExitCode"),
        Some(POISON_ANSWER),
    ));
    assert!(rig.session.run_host(&step_request("human:test")).is_err());
    assert_eq!(failure_class(&rig), "unknown");
    assert!(holds(&rig, 0).is_empty());
    assert_eq!(rig.settled()[0].reply, POISON_ANSWER);
    let text = notice_text(&rig);
    assert!(text.contains(POISON_ANSWER));
}

/// Grok: inferred overload words beside poison words in the task and answer.
#[test]
fn failure_grok_overload_poison_ignored() {
    let rig = rig();
    rig.set_sender("human:test");
    rig.set_prompt_text(POISON_TASK);
    rig.script_turn(failed(
        None,
        Some("Service Unavailable"),
        Some("ExitCode"),
        Some(POISON_ANSWER),
    ));
    assert!(rig.session.run_host(&step_request("human:test")).is_err());
    assert_eq!(failure_class(&rig), "unknown");
    assert!(holds(&rig, 0).is_empty());
    assert_eq!(rig.settled()[0].reply, POISON_ANSWER);
    let text = notice_text(&rig);
    assert!(text.contains(POISON_ANSWER));
}

/// Copilot: a typed 429 over an RPC error whose raw message echoes the
/// poison task. The typed value wins; the echo is never read.
#[test]
fn failure_copilot_rate_poison_ignored() {
    let rig = rig();
    rig.set_prompt_text(POISON_TASK);
    rig.script_error(WeftonError {
        code: ErrorCode::Unsupported,
        message: "agent returned an error for session/prompt".into(),
        details: [
            ("method".into(), JsonValue::String("session/prompt".into())),
            (
                "code".into(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::from_i64(429)),
            ),
            (
                "message".into(),
                JsonValue::String("usage limit reached, Retry-After: 86400, not signed in".into()),
            ),
            (
                "failure_class".into(),
                JsonValue::String("rate_limited".into()),
            ),
            (
                wefton_contracts::vendor_fault::VENDOR_WORDS_DETAIL_KEY.into(),
                JsonValue::String("***".into()),
            ),
        ]
        .into_iter()
        .collect(),
    });
    assert!(rig.session.run_host(&step_request("human:test")).is_err());
    assert_eq!(failure_class(&rig), "rate_limited");
    let held = holds(&rig, 0);
    assert_eq!(held.len(), 1);
    match &held[0].kind {
        wefton_usage::runtime_holds::HoldKind::Rate {
            next_eligible,
            retry_after,
            ..
        } => {
            assert!(*next_eligible <= 2000, "{next_eligible}");
            assert_eq!(*retry_after, None);
        }
        kind => panic!("rate hold expected, got {kind:?}"),
    }
}

/// pi: a typed quota from the provider code beside poison words in the
/// task and answer. The turn requeues under a capped hold.
#[test]
fn failure_pi_quota_poison_ignored() {
    let rig = rig();
    rig.set_sender("human:test");
    rig.set_prompt_text(POISON_TASK);
    rig.script_turn(failed(
        Some(tc::FailureClass::QuotaExhausted),
        Some("429: {\"code\":\"insufficient_quota\"}"),
        Some("RateLimited"),
        Some(POISON_ANSWER),
    ));
    let error = rig
        .session
        .run_host(&step_request("human:test"))
        .unwrap_err();
    assert_eq!(reason(&error), Some("runtime_quota_held"));
    assert_eq!(failure_class(&rig), "quota_exhausted");
    let held = holds(&rig, 0);
    assert_eq!(held.len(), 1);
    match &held[0].kind {
        wefton_usage::runtime_holds::HoldKind::Quota { reset_at } => {
            assert_eq!(
                *reset_at,
                Some(wefton_session_rules::runtime_failure::QUOTA_HOLD_END_CAP_MS)
            );
        }
        kind => panic!("quota hold expected, got {kind:?}"),
    }
    assert!(rig.settled().is_empty(), "quota leaves the request waiting");
    assert!(
        notice_text(&rig).contains(POISON_ANSWER),
        "quota keeps the answer"
    );
}

#[test]
fn failure_codex_null_info_without_vendor_class_is_unknown() {
    let rig = rig();
    rig.set_sender("human:test");
    rig.script_turn(failed(
        None,
        Some("usage limit reached"),
        Some("failed"),
        None,
    ));
    assert!(rig.session.run_host(&step_request("human:test")).is_err());
    assert_eq!(failure_class(&rig), "unknown");
    assert!(!inferred(&rig));
    assert!(holds(&rig, 0).is_empty());
    assert!(notice_text(&rig).contains("usage limit reached"));
}

fn quota_request(model: &str) -> wefton_feature_ports::sessions::SessionHostRequest {
    let mut request = step_request("human:test");
    request.model = Some(model.into());
    request
}

/// The account window is not used up, the model's is: the hold ends at
/// the binding window's reset.
#[test]
fn quota_model_window_only_binds_model() {
    let rig = rig();
    let hour = UNIX_EPOCH + Duration::from_secs(3_600);
    let week = UNIX_EPOCH + Duration::from_secs(7 * 86_400);
    rig.script_turn(failed_with_windows(
        Some(tc::FailureClass::QuotaExhausted),
        Some("usageLimitExceeded"),
        Some("failed"),
        None,
        vec![
            window("codex", "primary", None, 10.0, Some(hour), UNIX_EPOCH),
            window(
                "gpt-5",
                "primary",
                Some("gpt-5"),
                100.0,
                Some(week),
                UNIX_EPOCH,
            ),
        ],
    ));
    let error = rig.session.run_host(&quota_request("gpt-5")).unwrap_err();
    assert_eq!(reason(&error), Some("runtime_quota_held"));
    assert!(!inferred(&rig));
    let held = holds(&rig, 0);
    assert_eq!(held.len(), 1);
    match &held[0].kind {
        wefton_usage::runtime_holds::HoldKind::Quota { reset_at } => {
            assert_eq!(*reset_at, Some(7 * 86_400_000));
        }
        kind => panic!("quota hold expected, got {kind:?}"),
    }
}

/// Two used-up binding windows: the hold ends at the latest reset.
#[test]
fn quota_two_windows_latest_reset_wins() {
    let rig = rig();
    let hour = UNIX_EPOCH + Duration::from_secs(3_600);
    let two_hours = UNIX_EPOCH + Duration::from_secs(7_200);
    rig.script_turn(failed_with_windows(
        Some(tc::FailureClass::QuotaExhausted),
        Some("usageLimitExceeded"),
        Some("failed"),
        None,
        vec![
            window("codex", "primary", None, 100.0, Some(hour), UNIX_EPOCH),
            window(
                "codex",
                "secondary",
                None,
                100.0,
                Some(two_hours),
                UNIX_EPOCH,
            ),
        ],
    ));
    let error = rig
        .session
        .run_host(&step_request("human:test"))
        .unwrap_err();
    assert_eq!(reason(&error), Some("runtime_quota_held"));
    let held = holds(&rig, 0);
    assert_eq!(held.len(), 1);
    match &held[0].kind {
        wefton_usage::runtime_holds::HoldKind::Quota { reset_at } => {
            assert_eq!(*reset_at, Some(7_200_000));
        }
        kind => panic!("quota hold expected, got {kind:?}"),
    }
}

/// An update from before the turn started still dates the hold.
#[test]
fn quota_update_before_start_sets_end() {
    let rig = rig();
    rig.set_clock_ms(1_000_000);
    let at = UNIX_EPOCH + Duration::from_millis(1_000_000);
    let reset = UNIX_EPOCH + Duration::from_secs(3_600);
    rig.script_turn(failed_with_windows(
        Some(tc::FailureClass::QuotaExhausted),
        Some("usageLimitExceeded"),
        Some("failed"),
        None,
        vec![window(
            "codex",
            "primary",
            None,
            100.0,
            Some(reset),
            // Observed before the turn's start, newest of its window.
            at - Duration::from_secs(30),
        )],
    ));
    let error = rig
        .session
        .run_host(&step_request("human:test"))
        .unwrap_err();
    assert_eq!(reason(&error), Some("runtime_quota_held"));
    let held = holds(&rig, 1_000_000);
    assert_eq!(held.len(), 1);
    match &held[0].kind {
        wefton_usage::runtime_holds::HoldKind::Quota { reset_at } => {
            assert_eq!(*reset_at, Some(3_600_000));
        }
        kind => panic!("quota hold expected, got {kind:?}"),
    }
}

/// The newest update's reset passed during the turn: no end is known,
/// so the hold ends at the next live reading or after the cap.
#[test]
fn quota_reset_passed_during_turn_falls_back_to_cap() {
    let rig = rig();
    rig.set_clock_ms(10_000_000);
    let at = UNIX_EPOCH + Duration::from_millis(10_000_000);
    rig.script_turn(failed_with_windows(
        Some(tc::FailureClass::QuotaExhausted),
        Some("usageLimitExceeded"),
        Some("failed"),
        None,
        vec![window(
            "codex",
            "primary",
            None,
            100.0,
            Some(at - Duration::from_secs(60)),
            at - Duration::from_secs(30),
        )],
    ));
    let error = rig
        .session
        .run_host(&step_request("human:test"))
        .unwrap_err();
    assert_eq!(reason(&error), Some("runtime_quota_held"));
    let held = holds(&rig, 10_000_000);
    assert_eq!(held.len(), 1);
    match &held[0].kind {
        wefton_usage::runtime_holds::HoldKind::Quota { reset_at } => {
            assert_eq!(
                *reset_at,
                Some(10_000_000 + wefton_session_rules::runtime_failure::QUOTA_HOLD_END_CAP_MS)
            );
        }
        kind => panic!("quota hold expected, got {kind:?}"),
    }
}

/// A cancelled turn's answer settles too, with the reader line, and the
/// turn stays cancelled.
#[test]
fn notice_cancelled_answer_settles_with_line() {
    let rig = rig();
    rig.set_sender("human:test");
    let mut result = failed(None, None, Some("cancelled"), Some(POISON_ANSWER));
    result.status = tc::TurnStatus::Cancelled;
    rig.script_turn(result);
    assert!(rig.session.run_host(&step_request("human:test")).is_err());
    assert_eq!(rig.settled()[0].reply, POISON_ANSWER);
    let text = notice_text(&rig);
    assert!(text.contains(POISON_ANSWER));
    assert!(text.contains("The vendor ended this answer early: cancelled"));
}

#[test]
fn rootfail_partial_quote_has_no_quota_hold() {
    let rig = rig();
    rig.set_sender("human:test");
    rig.set_prompt_text(POISON_TASK);
    rig.script_turn(failed(
        None,
        Some("cannot handle usage limit reached"),
        Some("ExitCode"),
        Some("draft"),
    ));
    let _ = rig.session.run_host(&step_request("human:test"));
    assert_eq!(failure_class(&rig), "unknown");
    assert!(holds(&rig, 0).is_empty());
}

#[test]
fn rootfail_later_quota_sample_at_same_time_wins() {
    let rig = rig();
    let hour = UNIX_EPOCH + Duration::from_secs(3_600);
    rig.script_turn(failed_with_windows(
        Some(tc::FailureClass::QuotaExhausted),
        None,
        Some("failed"),
        None,
        vec![
            window("codex", "primary", None, 100.0, Some(hour), UNIX_EPOCH),
            window("codex", "primary", None, 0.0, None, UNIX_EPOCH),
        ],
    ));
    let _ = rig.session.run_host(&step_request("human:test"));
    assert_eq!(
        holds(&rig, 0)[0].kind,
        wefton_usage::runtime_holds::HoldKind::Quota {
            reset_at: Some(wefton_session_rules::runtime_failure::QUOTA_HOLD_END_CAP_MS),
        },
    );
}

#[test]
fn host_quota_uses_each_reset_and_reports_the_last_covering_hold() {
    use wefton_usage::runtime_holds::deadline;
    for (account, model) in [(60, 3600), (3600, 60)] {
        let rig = rig();
        let at = |secs| Some(UNIX_EPOCH + Duration::from_secs(secs));
        rig.script_turn(failed_with_windows(
            Some(tc::FailureClass::QuotaExhausted),
            None,
            Some("failed"),
            None,
            vec![
                window("codex", "primary", None, 100.0, at(30), UNIX_EPOCH),
                window("codex", "secondary", None, 100.0, at(account), UNIX_EPOCH),
                window(
                    "gpt-5",
                    "primary",
                    Some("gpt-5"),
                    100.0,
                    at(model),
                    UNIX_EPOCH,
                ),
            ],
        ));
        let error = rig.session.run_host(&quota_request("gpt-5")).unwrap_err();
        assert_eq!(reason(&error), Some("runtime_quota_held"));
        let group = if account > model { "default" } else { "gpt-5" };
        assert_eq!(
            error.details["quota_group"],
            JsonValue::String(group.into())
        );
        let all = holds(&rig, 0);
        assert_eq!(all.len(), 2);
        for (name, secs) in [("default", account), ("gpt-5", model)] {
            let row = all.iter().find(|h| h.quota_group() == name).unwrap();
            assert_eq!(deadline(row), Some(secs * 1_000));
        }
        let remaining = holds(&rig, 61_000);
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].quota_group(), group);
    }
}

pub use crate::u_c5_transports_g_structured_cli_common;
use u_c5_transports_g_structured_cli_common::*;

#[test]
fn t13_structured_cli_jsonl_ok() {
    let result = classify(&exited(&progress_result()), ParseMode::Jsonl);
    assert_eq!(result.status, TurnStatus::Completed);
    assert_eq!(result.reply, Some("done".to_string()));
    assert_eq!(result.exit_code, Some(0));
    assert_eq!(result.reason, None);
    assert_eq!(result.events.len(), 2);
    assert_eq!(text_of(&result.events[0], "type"), Some("progress"));
}

#[test]
fn t13_structured_cli_events_text_join() {
    let map = EventMap {
        result_event: Some("end".to_string()),
        text_event: Some("text".to_string()),
        error_event: Some("error".to_string()),
        ..event_map()
    };
    let stdout = jl(&[
        json!({"type": "text", "text": "hello "}),
        json!({"type": "text", "text": "world"}),
        json!({"type": "end", "sessionId": "grok-session-1", "stopReason": "completed"}),
    ]);
    let result = classify_events(&exited(&stdout), &map);
    assert_eq!(result.status, TurnStatus::Completed);
    assert_eq!(result.reply, Some("hello world".to_string()));
    assert!(
        result.session_id == Some("grok-session-1".to_string()),
        "session id differs"
    );
}

#[test]
fn t13_structured_cli_events_auth_failed() {
    let map = EventMap {
        result_event: Some("end".to_string()),
        error_event: Some("error".to_string()),
        ..event_map()
    };
    let stdout = jl(&[json!({"type": "error", "message": "subscription expired; please log in"})]);
    let result = classify_events(&capture(CaptureOutcome::Exited, Some(1), &stdout), &map);
    assert!(
        failure_of(&result)
            == (
                TurnStatus::Failed,
                Some(StructuredFailureReason::ExitCode),
                None
            ),
        "result differs"
    );
    assert_eq!(result.exit_code, Some(1));
    assert!(result.partial_output == stdout, "output differs");
    assert!(
        result.events
            == vec![jv(
                json!({"type": "error", "message": "subscription expired; please log in"})
            )],
        "events differ"
    );
}

#[test]
fn t13_structured_cli_events_no_end() {
    let map = EventMap {
        result_event: Some("end".to_string()),
        text_event: Some("text".to_string()),
        ..event_map()
    };
    let stdout = jl(&[json!({"type": "text", "text": "partial"})]);
    let result = classify_events(&exited(&stdout), &map);
    assert!(
        failure_of(&result)
            == (
                TurnStatus::Failed,
                Some(StructuredFailureReason::IncompleteReply),
                Some("partial".to_owned())
            ),
        "result differs"
    );
}

#[test]
fn t13_structured_cli_copilot_fields() {
    let stdout = jl(&[
        json!({"event": "assistant.message", "parentToolCallId": "subagent-call",
            "content": "wrong"}),
        json!({"type": "assistant.message", "session_id": "copilot-session",
            "content": "answer"}),
        json!({"event": "result", "usage": {"premiumRequests": 1}}),
    ]);
    let result = classify_events(&exited(&stdout), &copilot_map());
    assert_eq!(result.status, TurnStatus::Completed);
    assert_eq!(result.reply, Some("answer".to_string()));
    assert!(
        result.session_id == Some("copilot-session".to_string()),
        "session id differs"
    );
}

#[test]
fn t13_structured_cli_copilot_empty_reply() {
    let stdout = jl(&[
        json!({"type": "assistant.message", "content": ""}),
        json!({"type": "result"}),
    ]);
    let result = classify_events(&exited(&stdout), &copilot_map());
    assert!(
        failure_of(&result)
            == (
                TurnStatus::Failed,
                Some(StructuredFailureReason::EmptyReply),
                None
            ),
        "result differs"
    );
}

#[test]
fn t13_structured_cli_copilot_session_error() {
    let map = EventMap {
        result_event: Some("result".to_string()),
        error_event: Some("session.error".to_string()),
        ..event_map()
    };
    let quota = jl(&[json!({"type": "session.error", "message": "monthly limit reached"})]);
    let result = classify_events(&exited(&quota), &map);
    assert!(
        failure_of(&result)
            == (
                TurnStatus::Failed,
                Some(StructuredFailureReason::ReportedError),
                None
            ),
        "result differs"
    );
    assert!(result.partial_output == quota, "quota evidence differs");
    assert!(
        result.events
            == vec![jv(
                json!({"type": "session.error", "message": "monthly limit reached"})
            )],
        "quota event differs"
    );
    let auth = jl(&[json!({"type": "session.error", "message": "authentication token expired"})]);
    let result = classify_events(&exited(&auth), &map);
    assert!(
        failure_of(&result)
            == (
                TurnStatus::Failed,
                Some(StructuredFailureReason::ReportedError),
                None
            ),
        "result differs"
    );
    assert!(result.partial_output == auth, "auth evidence differs");
    assert!(
        result.events
            == vec![jv(
                json!({"type": "session.error", "message": "authentication token expired"})
            )],
        "auth event differs"
    );
}

#[test]
fn t13_structured_cli_fallback_type_field() {
    let map = EventMap {
        event_type_field: Some("type".to_string()),
        fallback_type_field: Some("kind".to_string()),
        text_event: Some("text".to_string()),
        result_event: Some("end".to_string()),
        ..event_map()
    };
    let stdout = jl(&[
        json!({"kind": "text", "text": "answer"}),
        json!({"kind": "end"}),
    ]);
    let result = classify_events(&exited(&stdout), &map);
    assert_eq!(result.status, TurnStatus::Completed);
    assert_eq!(result.reply, Some("answer".to_string()));
}

#[test]
fn t13_structured_cli_no_result_event() {
    let stdout = jl(&[json!({"type": "progress", "text": "working"})]);
    let result = classify(&exited(&stdout), ParseMode::Jsonl);
    assert!(
        failure_of(&result)
            == (
                TurnStatus::Failed,
                Some(StructuredFailureReason::IncompleteReply),
                None
            ),
        "result differs"
    );
    assert_eq!(result.exit_code, Some(0));
}

#[test]
fn t13_structured_cli_empty_stdout_exit0() {
    let result = classify(&exited(""), ParseMode::Jsonl);
    assert!(
        failure_of(&result)
            == (
                TurnStatus::Failed,
                Some(StructuredFailureReason::IncompleteReply),
                None
            ),
        "result differs"
    );
}

#[test]
fn t13_structured_cli_nonzero_exit() {
    let stdout = jl(&[json!({"type": "error", "text": "boom"})]);
    let result = classify(
        &capture(CaptureOutcome::Exited, Some(2), &stdout),
        ParseMode::Jsonl,
    );
    assert!(
        failure_of(&result)
            == (
                TurnStatus::Failed,
                Some(StructuredFailureReason::ExitCode),
                None
            ),
        "result differs"
    );
    assert_eq!(result.exit_code, Some(2));
}

#[test]
fn t13_structured_cli_nonzero_valid_answer() {
    let stdout = jl(&[json!({"type": "result", "text": "answer"})]);
    let result = classify(
        &capture(CaptureOutcome::Exited, Some(3), &stdout),
        ParseMode::Jsonl,
    );
    assert!(
        failure_of(&result)
            == (
                TurnStatus::Failed,
                Some(StructuredFailureReason::ExitCode),
                Some("answer".to_owned())
            ),
        "result differs"
    );
}

#[test]
fn t13_structured_cli_nonzero_before_grace() {
    let stdout = jl(&[json!({"type": "result", "text": "answer"})]);
    let mut run = capture(CaptureOutcome::Exited, Some(3), &stdout);
    run.result_grace_expired = false;
    let result = classify(&run, ParseMode::Jsonl);
    assert!(
        failure_of(&result)
            == (
                TurnStatus::Failed,
                Some(StructuredFailureReason::ExitCode),
                Some("answer".to_owned())
            ),
        "result differs"
    );
    assert_eq!(result.exit_code, Some(3));
}

#[test]
fn t13_structured_cli_answer_after_grace() {
    let stdout = format!(
        "{}{}",
        jl(&[json!({"type": "result", "text": "done"})]),
        "x".repeat(200)
    );
    let mut run = exited(&stdout);
    run.result_grace_expired = true;
    let result = classify(&run, ParseMode::Jsonl);
    assert_eq!(result.status, TurnStatus::Completed);
    assert_eq!(result.reply, Some("done".to_string()));
    assert!(result.result_grace_expired);
}

#[test]
fn t13_structured_cli_timed_out() {
    let result = classify(
        &capture(CaptureOutcome::TimedOut, None, ""),
        ParseMode::Jsonl,
    );
    assert_eq!(result.status, TurnStatus::TimedOut);
    assert_eq!(result.reason, Some(StructuredFailureReason::Timeout));
    assert_eq!(result.reply, None);
    assert!(result.partial_output.is_empty(), "output differs");
}

#[test]
fn t13_structured_cli_output_limit() {
    let run = capture(CaptureOutcome::OutputLimit, None, &"y".repeat(65536));
    let result = classify(&run, ParseMode::Jsonl);
    assert!(
        failure_of(&result)
            == (
                TurnStatus::Failed,
                Some(StructuredFailureReason::OutputLimit),
                None
            ),
        "result differs"
    );
    assert!(result.partial_output.len() <= 65536);
}

#[test]
fn t13_structured_cli_2mib_whole() {
    let result = classify(&exited(&"x".repeat(2 * 1024 * 1024)), ParseMode::Jsonl);
    assert!(
        failure_of(&result)
            == (
                TurnStatus::Failed,
                Some(StructuredFailureReason::IncompleteReply),
                None
            ),
        "result differs"
    );
    assert!(result.partial_output.len() >= 2_097_152);
}

#[test]
fn t13_structured_cli_cancelled() {
    let result = classify(
        &capture(CaptureOutcome::Cancelled, None, ""),
        ParseMode::Jsonl,
    );
    assert_eq!(result.status, TurnStatus::Cancelled);
    assert_eq!(result.reason, Some(StructuredFailureReason::Cancelled));
    assert_eq!(result.reply, None);
}

#[test]
fn t13_structured_cli_resume_missing() {
    let result = classify(
        &capture(CaptureOutcome::ResumeMissing, None, ""),
        ParseMode::Jsonl,
    );
    assert!(
        failure_of(&result)
            == (
                TurnStatus::Failed,
                Some(StructuredFailureReason::ResumeMissing),
                None
            ),
        "result differs"
    );
}

#[test]
fn t13_structured_cli_spawn_error_code() {
    for code in ["ENOENT", "EACCES", "ENAMETOOLONG"] {
        let mut run = capture(CaptureOutcome::SpawnError, None, "");
        run.os_error_code = Some(code.to_string());
        let result = classify(&run, ParseMode::Jsonl);
        assert!(
            failure_of(&result)
                == (
                    TurnStatus::Failed,
                    Some(StructuredFailureReason::SpawnError),
                    None
                ),
            "result differs"
        );
        assert_eq!(result.exit_code, None);
        assert_eq!(result.os_error_code, Some(code.to_string()));
    }
}

#[test]
fn t13_structured_cli_text_trimmed() {
    let result = classify(&exited("plain reply\n"), ParseMode::Text);
    assert_eq!(result.status, TurnStatus::Completed);
    assert_eq!(result.reply, Some("plain reply".to_string()));
    assert!(result.events.is_empty());
    assert!(result.partial_output == "plain reply\n", "output differs");
}

#[test]
fn t13_structured_cli_text_sanitized() {
    let noisy = "\u{1b}[32mgreen\u{1b}[0m\u{1b}]0;title\u{7}\rOVERWRITE\u{0}done";
    let result = classify(&exited(noisy), ParseMode::Text);
    assert_eq!(result.status, TurnStatus::Completed);
    assert_eq!(result.reply, Some("green\nOVERWRITEdone".to_string()));
    assert!(
        result.partial_output == "green\nOVERWRITEdone",
        "output differs"
    );
    assert!(!result.partial_output.contains('\u{1b}') && !result.partial_output.contains('\0'));
}

#[test]
fn t13_structured_cli_is_error_result() {
    let stdout = jl(&[json!({"type": "result", "is_error": true,
        "text": "I could not finish the task"})]);
    let result = classify(&exited(&stdout), ParseMode::Jsonl);
    assert!(
        failure_of(&result)
            == (
                TurnStatus::Failed,
                Some(StructuredFailureReason::ReportedError),
                Some("I could not finish the task".to_owned())
            ),
        "result differs"
    );
    assert_eq!(result.exit_code, Some(0));
    assert_eq!(
        field(&result.events[0], "is_error"),
        Some(&JsonValue::Bool(true))
    );
}

#[test]
fn t13_structured_cli_later_result_wins() {
    let stdout = jl(&[
        json!({"type": "result", "is_error": true, "text": "retry failed"}),
        json!({"type": "result", "text": "fixed"}),
    ]);
    let result = classify(&exited(&stdout), ParseMode::Jsonl);
    assert_eq!(result.status, TurnStatus::Completed);
    assert_eq!(result.reply, Some("fixed".to_string()));
}

#[test]
fn t13_structured_cli_malformed_line_event() {
    let stdout = format!(
        "not json at all\n{}",
        jl(&[json!({"type": "result",
        "text": "after bad line"})])
    );
    let result = classify(&exited(&stdout), ParseMode::Jsonl);
    assert_eq!(result.status, TurnStatus::Completed);
    assert_eq!(result.reply, Some("after bad line".to_string()));
    assert!(
        result.events[0] == jv(json!({"type": "parse_error", "line": "not json at all"})),
        "event differs"
    );
}

#[test]
fn t13_structured_cli_jsonl_text_ignore_json() {
    let map = status_map(None);
    let run = exited(&progress_result());
    let result = classify_structured(&run, ParseMode::Jsonl, Some(&map), None, None);
    assert_eq!(result.reply, Some("done".to_string()));
    assert!(result.usage.is_none(), "usage differs");
    assert!(result.session_id.is_none(), "session id differs");
    let plain = exited("plain reply\n");
    let text = classify_structured(&plain, ParseMode::Text, Some(&map), None, None);
    assert_eq!(text.reply, Some("plain reply".to_string()));
}

#[test]
fn t13_structured_cli_json_ok() {
    let map = JsonMap {
        status_field: Some("status".to_string()),
        ok_values: Some(vec!["SUCCESS".to_string()]),
        usage_field: Some("usage".to_string()),
        session_field: Some("conversation_id".to_string()),
        ..json_map("response")
    };
    let stdout = format!(
        "{}\n",
        json!({"conversation_id": "565168c3-82cb-427e-9ed9-34da9e8a2abc", "status": "SUCCESS",
            "usage": {"input_tokens": 10, "output_tokens": 2, "thinking_tokens": 0,
                "cache_read_tokens": 0, "total_tokens": 12}, "response": "OK\n"})
    );
    let result = classify_json(&exited(&stdout), &map);
    assert_eq!(result.status, TurnStatus::Completed);
    assert_eq!(result.reply, Some("OK\n".to_string()));
    assert!(result.events.is_empty());
    assert!(
        result.session_id == Some("565168c3-82cb-427e-9ed9-34da9e8a2abc".to_string()),
        "session id differs"
    );
    let usage = json!({"input_tokens": 10, "output_tokens": 2, "thinking_tokens": 0,
        "cache_read_tokens": 0, "total_tokens": 12});
    assert!(result.usage == Some(jv(usage)), "usage differs");
    assert_eq!(result.reason, None);
}

#[test]
fn t13_structured_cli_json_proto_keys() {
    let stdout = "{\"__proto__\":\"proto reply\",\"constructor\":\"constructor reply\"}\n";
    let result = classify_json(&exited(stdout), &json_map("__proto__"));
    assert_eq!(result.status, TurnStatus::Completed);
    assert_eq!(result.reply, Some("proto reply".to_string()));
    let result = classify_json(&exited(stdout), &json_map("constructor"));
    assert_eq!(result.status, TurnStatus::Completed);
    assert_eq!(result.reply, Some("constructor reply".to_string()));
}

#[test]
fn t13_structured_cli_json_noisy_last_object() {
    let stdout = format!("starting\nthinking...\n{}", answer("SUCCESS", "OK\n"));
    let result = classify_json(&exited(&stdout), &json_map("response"));
    assert_eq!(result.status, TurnStatus::Completed);
    assert_eq!(result.reply, Some("OK\n".to_string()));
}

#[test]
fn t13_structured_cli_json_bad_json() {
    let result = classify_json(
        &exited("{\"response\": \"unterminated\n"),
        &json_map("response"),
    );
    assert!(
        failure_of(&result)
            == (
                TurnStatus::Failed,
                Some(StructuredFailureReason::IncompleteReply),
                None
            ),
        "result differs"
    );
    assert_eq!(result.exit_code, Some(0));
    assert_eq!(text_of(&result.events[0], "type"), Some("parse_error"));
    assert!(
        text_of(&result.events[0], "line") == Some("{\"response\": \"unterminated"),
        "event differs"
    );
}

#[test]
fn t13_structured_cli_json_empty_stdout() {
    let result = classify_json(&exited(""), &json_map("response"));
    assert!(
        failure_of(&result)
            == (
                TurnStatus::Failed,
                Some(StructuredFailureReason::IncompleteReply),
                None
            ),
        "result differs"
    );
    assert_eq!(text_of(&result.events[0], "type"), Some("parse_error"));
}

#[test]
fn t13_structured_cli_json_array() {
    let result = classify_json(&exited("[\"response\"]\n"), &json_map("response"));
    assert!(
        failure_of(&result)
            == (
                TurnStatus::Failed,
                Some(StructuredFailureReason::IncompleteReply),
                None
            ),
        "result differs"
    );
}

#[test]
fn t13_structured_cli_json_missing_reply() {
    let stdout = answer("SUCCESS", "OK\n");
    let result = classify_json(&exited(&stdout), &json_map("no_such_field"));
    assert!(
        failure_of(&result)
            == (
                TurnStatus::Failed,
                Some(StructuredFailureReason::IncompleteReply),
                None
            ),
        "result differs"
    );
}

#[test]
fn t13_structured_cli_json_nonstring_reply() {
    let stdout = answer("SUCCESS", "OK\n");
    let result = classify_json(&exited(&stdout), &json_map("usage"));
    assert!(
        failure_of(&result)
            == (
                TurnStatus::Failed,
                Some(StructuredFailureReason::IncompleteReply),
                None
            ),
        "result differs"
    );
}

#[test]
fn t13_structured_cli_json_error_status() {
    let result = classify_json(
        &exited(&answer("ERROR", "could not finish")),
        &status_map(None),
    );
    assert!(
        failure_of(&result)
            == (
                TurnStatus::Failed,
                Some(StructuredFailureReason::ReportedError),
                Some("could not finish".to_owned())
            ),
        "result differs"
    );
    assert_eq!(result.exit_code, Some(0));
}

#[test]
fn t13_structured_cli_json_explicit_ok_values() {
    let map = status_map(Some(vec!["ERROR"]));
    let accepted = classify_json(&exited(&answer("ERROR", "could not finish")), &map);
    assert_eq!(accepted.status, TurnStatus::Completed);
    assert_eq!(accepted.reply, Some("could not finish".to_string()));
    let refused = classify_json(&exited(&answer("SUCCESS", "could not finish")), &map);
    assert!(
        failure_of(&refused)
            == (
                TurnStatus::Failed,
                Some(StructuredFailureReason::ReportedError),
                Some("could not finish".to_owned())
            ),
        "result differs"
    );
}

#[test]
fn t13_structured_cli_json_no_status_field() {
    let result = classify_json(
        &exited(&answer("ERROR", "could not finish")),
        &json_map("response"),
    );
    assert_eq!(result.status, TurnStatus::Completed);
    assert_eq!(result.reply, Some("could not finish".to_string()));
}

#[test]
fn t13_structured_cli_json_usage_session_typed() {
    let map = JsonMap {
        usage_field: Some("response".to_string()),
        session_field: Some("usage".to_string()),
        ..json_map("response")
    };
    let result = classify_json(&exited(&answer("SUCCESS", "OK\n")), &map);
    assert_eq!(result.status, TurnStatus::Completed);
    assert!(result.usage.is_none(), "usage differs");
    assert!(result.session_id.is_none(), "session id differs");
}

#[test]
fn t13_structured_cli_json_absent_usage_session() {
    let map = JsonMap {
        usage_field: Some("absent".to_string()),
        session_field: Some("absent".to_string()),
        ..json_map("response")
    };
    let result = classify_json(&exited(&answer("SUCCESS", "OK\n")), &map);
    assert_eq!(result.status, TurnStatus::Completed);
    assert!(result.usage.is_none(), "usage differs");
    assert!(result.session_id.is_none(), "session id differs");
}

#[test]
fn t13_structured_cli_json_exit_nonzero() {
    let run = capture(CaptureOutcome::Exited, Some(1), &answer("SUCCESS", "OK\n"));
    let result = classify_json(&run, &json_map("response"));
    assert!(
        failure_of(&result)
            == (
                TurnStatus::Failed,
                Some(StructuredFailureReason::ExitCode),
                Some("OK\n".to_owned())
            ),
        "result differs"
    );
    assert_eq!(result.exit_code, Some(1));
}

#[test]
fn t13_structured_cli_json_timed_out() {
    let result = classify_json(
        &capture(CaptureOutcome::TimedOut, None, ""),
        &json_map("response"),
    );
    assert_eq!(result.status, TurnStatus::TimedOut);
    assert_eq!(result.reason, Some(StructuredFailureReason::Timeout));
    assert_eq!(result.reply, None);
    assert!(result.events.is_empty());
}

#[test]
fn t13_structured_cli_json_cancelled() {
    let run = capture(CaptureOutcome::Cancelled, None, "");
    let result = classify_json(&run, &json_map("response"));
    assert_eq!(result.status, TurnStatus::Cancelled);
    assert_eq!(result.reason, Some(StructuredFailureReason::Cancelled));
    assert_eq!(result.reply, None);
}

#[test]
fn t13_structured_cli_json_output_limit() {
    let run = capture(CaptureOutcome::OutputLimit, None, "{");
    let result = classify_json(&run, &json_map("response"));
    assert!(
        failure_of(&result)
            == (
                TurnStatus::Failed,
                Some(StructuredFailureReason::OutputLimit),
                None
            ),
        "result differs"
    );
}

#[test]
fn t13_structured_cli_json_long_reply() {
    let stdout = answer("SUCCESS", &"r".repeat(30000));
    let result = classify_json(&exited(&stdout), &json_map("response"));
    assert_eq!(result.status, TurnStatus::Completed);
    assert_eq!(result.reply.map(|reply| reply.len()), Some(30000));
}

const ANSWER_PATTERN: &str = r"► \*\*ANSWER\*\*\s*(.*?)\s*Tokens:";
const SAMPLE_STDOUT: &str = "Example CLI\r\nModel: sample\r\n\r\n--------------\r\n► **THINKING**\r\n\r\nthinking it over\r\n\r\n------------\r\n► **ANSWER**\r\n\r\nOK\r\n\r\nTokens: 640 sent, 66 received.\r\n";

#[test]
fn t13_structured_cli_pattern_answer_block() {
    let result = classify_text(&exited(SAMPLE_STDOUT), Some(ANSWER_PATTERN));
    assert_eq!(result.status, TurnStatus::Completed);
    assert_eq!(result.reply, Some("OK".to_string()));
    assert!(
        result.partial_output == SAMPLE_STDOUT.replace("\r\n", "\n"),
        "output differs"
    );
    assert!(result.events.is_empty());
}

#[test]
fn t13_structured_cli_pattern_last_match() {
    let stdout = "ANSWER: first\nnoise\nANSWER: second\n";
    let result = classify_text(&exited(stdout), Some(r"ANSWER: (\w+)"));
    assert_eq!(result.status, TurnStatus::Completed);
    assert_eq!(result.reply, Some("second".to_string()));
}

#[test]
fn t13_structured_cli_pattern_no_match() {
    let result = classify_text(&exited("  plain text  \n"), Some(r"NOPE (\w+)"));
    assert_eq!(result.status, TurnStatus::Completed);
    assert_eq!(result.reply, Some("plain text".to_string()));
}

#[test]
fn t13_structured_cli_pattern_empty_group() {
    let result = classify_text(
        &exited("ANSWER:\n\nTokens: 1\n"),
        Some(r"ANSWER:\s*(.*?)\s*Tokens:"),
    );
    assert_eq!(result.status, TurnStatus::Completed);
    assert_eq!(result.reply, Some("ANSWER:\n\nTokens: 1".to_string()));
}

#[test]
fn t13_structured_cli_pattern_named_group() {
    let named = classify_text(&exited("ANSWER: yes\n"), Some(r"ANSWER: (?<reply>\w+)"));
    assert_eq!(named.reply, Some("yes".to_string()));
    let plain = classify_text(&exited("ANSWER: no\n"), Some(r"(?:ANSWER): (\w+)"));
    assert_eq!(plain.reply, Some("no".to_string()));
}

#[test]
fn t13_structured_cli_pattern_failed_run() {
    let run = capture(CaptureOutcome::Exited, Some(1), SAMPLE_STDOUT);
    let result = classify_text(&run, Some(ANSWER_PATTERN));
    assert!(
        failure_of(&result)
            == (
                TurnStatus::Failed,
                Some(StructuredFailureReason::ExitCode),
                None
            ),
        "result differs"
    );
}

fn usage_map() -> EventMap {
    EventMap {
        event_type_field: Some("type".to_string()),
        result_event: Some("result".to_string()),
        result_text_field: Some("result".to_string()),
        ..event_map()
    }
}

fn usage_stdout(incomplete: bool) -> String {
    jl(&[json!({"type": "result", "result": "done",
        "usage": {"input_tokens": 20, "output_tokens": 3, "total_tokens": 23},
        "usage_is_incomplete": incomplete})])
}

#[test]
fn t13_structured_cli_events_usage_complete() {
    let result = classify_events(&exited(&usage_stdout(false)), &usage_map());
    assert_eq!(result.status, TurnStatus::Completed);
    let usage = json!({"input_tokens": 20, "output_tokens": 3, "total_tokens": 23});
    assert!(result.usage == Some(jv(usage)), "usage differs");
}

#[test]
fn t13_structured_cli_events_usage_incomplete() {
    let result = classify_events(&exited(&usage_stdout(true)), &usage_map());
    assert_eq!(result.status, TurnStatus::Completed);
    assert_eq!(result.reply, Some("done".to_string()));
    assert!(result.usage.is_none(), "usage differs");
}

#[test]
fn t13_structured_cli_pi_default_pong() {
    let result = pi_run(&pi_records(Some(pi_assistant("pong")), true), 0);
    assert_eq!(result.status, TurnStatus::Completed);
    assert!(result.reply == Some("pong".to_string()), "reply differs");
}

#[test]
fn t13_structured_cli_pi_proto_keys() {
    let records: Vec<serde_json::Value> = pi_records(Some(pi_assistant("pong")), true)
        .into_iter()
        .map(|mut record| {
            record["__proto__"] = json!({"polluted": true});
            record["constructor"] = json!("data");
            record
        })
        .collect();
    let result = pi_run(&records, 0);
    assert_eq!(result.status, TurnStatus::Completed);
    assert!(result.reply == Some("pong".to_string()), "reply differs");
}

#[test]
fn t13_structured_cli_pi_tool_call() {
    let records = vec![
        json!({"type": "message_end", "message": {"role": "user",
            "content": [{"type": "text", "text": "check the parser"}]}}),
        json!({"type": "message_end", "message": {"role": "assistant", "stopReason": "toolUse",
            "content": [{"type": "toolCall", "name": "send", "arguments": {}}]}}),
        json!({"type": "message_end", "message": {"role": "toolResult",
            "content": [{"type": "text", "text": "sent"}]}}),
        pi_assistant("done\n\nSEND lead: Please check the parser."),
        json!({"type": "agent_settled", "aborted": false}),
    ];
    let result = pi_run(&records, 0);
    assert_eq!(result.status, TurnStatus::Completed);
    assert_eq!(
        result.reply,
        Some("done\n\nSEND lead: Please check the parser.".to_string())
    );
}

#[test]
fn t13_structured_cli_pi_no_settled() {
    let result = pi_run(&pi_records(Some(pi_assistant("pong")), false), 0);
    assert!(
        failure_of(&result)
            == (
                TurnStatus::Failed,
                Some(StructuredFailureReason::IncompleteReply),
                Some("pong".into())
            ),
        "result differs"
    );
}

#[test]
fn t13_structured_cli_pi_stop_error() {
    let failing = json!({"type": "message_end", "message": {"role": "assistant",
        "content": [{"type": "text", "text": "pong"}], "stopReason": "error",
        "errorMessage": "overloaded"}});
    let result = pi_run(&pi_records(Some(failing), true), 0);
    assert!(
        failure_of(&result)
            == (
                TurnStatus::Failed,
                Some(StructuredFailureReason::ReportedError),
                Some("pong".into())
            ),
        "result differs"
    );
}

#[test]
fn t13_structured_cli_pi_no_assistant() {
    let result = pi_run(&pi_records(None, true), 0);
    assert_eq!(result.status, TurnStatus::Failed);
    assert_eq!(
        result.reason,
        Some(StructuredFailureReason::IncompleteReply)
    );
}

#[test]
fn t13_structured_cli_pi_nonzero_exit() {
    let result = pi_run(&pi_records(Some(pi_assistant("pong")), true), 3);
    assert_eq!(result.status, TurnStatus::Failed);
    assert_eq!(result.reason, Some(StructuredFailureReason::ExitCode));
}

#[test]
fn t13_structured_cli_jsonmap_valid_defaults() {
    let with_status = normalize_json_map(&jv(json!({"replyField": "response",
        "statusField": "status"})));
    let expected = JsonMap {
        reply_field: "response".to_string(),
        status_field: Some("status".to_string()),
        ok_values: Some(vec!["SUCCESS".to_string()]),
        usage_field: None,
        session_field: None,
    };
    assert_eq!(with_status, Ok(expected));
    let alone = normalize_json_map(&jv(json!({"replyField": "response"})));
    assert_eq!(alone, Ok(json_map("response")));
}

#[test]
fn t13_structured_cli_jsonmap_reply_field() {
    assert_eq!(
        refusal_of(json!({})),
        (
            ErrorCode::InvalidInput,
            "jsonMap: replyField is required".to_string()
        )
    );
    let rule = format!("jsonMap: replyField {FIELD_RULE}");
    assert_eq!(
        refusal_of(json!({"replyField": ""})),
        (ErrorCode::InvalidInput, rule.to_string())
    );
    assert_eq!(
        refusal_of(json!({"replyField": 3})),
        (ErrorCode::InvalidInput, rule.to_string())
    );
    assert_eq!(
        refusal_of(json!({"replyField": "a.b"})),
        (ErrorCode::InvalidInput, rule.to_string())
    );
}

#[test]
fn t13_structured_cli_jsonmap_shape() {
    let shape = "jsonMap: an object is required with parse json";
    assert_eq!(
        refusal_of(json!(null)),
        (ErrorCode::InvalidInput, shape.to_string())
    );
    assert_eq!(
        refusal_of(json!([])),
        (ErrorCode::InvalidInput, shape.to_string())
    );
    assert_eq!(
        refusal_of(json!({"replyField": "response", "unknown": "x"})),
        (
            ErrorCode::InvalidInput,
            "jsonMap: unknown key unknown".to_string()
        )
    );
}

#[test]
fn t13_structured_cli_jsonmap_status_field() {
    let map = json!({"replyField": "response", "statusField": "x-y"});
    assert_eq!(
        refusal_of(map),
        (
            ErrorCode::InvalidInput,
            format!("jsonMap: statusField {FIELD_RULE}")
        )
    );
}

#[test]
fn t13_structured_cli_jsonmap_ok_values() {
    let rule = "jsonMap: okValues must be a non-empty array of strings";
    let empty = json!({"replyField": "response", "statusField": "status", "okValues": []});
    assert_eq!(
        refusal_of(empty),
        (ErrorCode::InvalidInput, rule.to_string())
    );
    let number = json!({"replyField": "response", "statusField": "status", "okValues": [1]});
    assert_eq!(
        refusal_of(number),
        (ErrorCode::InvalidInput, rule.to_string())
    );
}

#[test]
fn t13_structured_cli_jsonmap_ok_without_status() {
    let map = json!({"replyField": "response", "okValues": ["SUCCESS"]});
    assert_eq!(
        refusal_of(map),
        (
            ErrorCode::InvalidInput,
            "jsonMap: okValues needs statusField".to_string()
        )
    );
}

#[test]
fn t13_structured_cli_jsonmap_usage_session() {
    let usage = json!({"replyField": "response", "usageField": 7});
    assert_eq!(
        refusal_of(usage),
        (
            ErrorCode::InvalidInput,
            format!("jsonMap: usageField {FIELD_RULE}")
        )
    );
    let session = json!({"replyField": "response", "sessionField": ""});
    assert_eq!(
        refusal_of(session),
        (
            ErrorCode::InvalidInput,
            format!("jsonMap: sessionField {FIELD_RULE}")
        )
    );
}

#[test]
fn t13_structured_cli_run_jsonmap_no_spawn() {
    let port = CountingPort::new();
    let missing = request(ParseMode::Json);
    let error = refused(&port, &missing);
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.message,
        "jsonMap: an object is required with parse json"
    );
    let invalid = StructuredCliRequest {
        json_map: Some(json_map("a.b")),
        ..request(ParseMode::Json)
    };
    let error = refused(&port, &invalid);
    assert_eq!(error.code, ErrorCode::InvalidInput);
    let rule = "jsonMap: fields must be top-level keys of letters, digits and underscores";
    assert_eq!(error.message, rule);
    assert_eq!(port.spawn_count(), 0);
}

#[test]
fn t13_structured_cli_run_jsonmap_wrong_parse() {
    let port = CountingPort::new();
    let wrong = StructuredCliRequest {
        json_map: Some(json_map("response")),
        ..request(ParseMode::Text)
    };
    let error = refused(&port, &wrong);
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "jsonMap is only valid with parse json");
    assert_eq!(port.spawn_count(), 0);
}

#[test]
fn t13_structured_cli_run_empty_command() {
    let port = CountingPort::new();
    let empty = StructuredCliRequest {
        command: String::new(),
        ..request(ParseMode::Jsonl)
    };
    let error = refused(&port, &empty);
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "command must be a non-empty string");
    assert_eq!(port.spawn_count(), 0);
}

#[test]
fn t13_structured_cli_run_bad_pattern_no_spawn() {
    let port = CountingPort::new();
    let text_with = |pattern: &str| StructuredCliRequest {
        reply_pattern: Some(pattern.to_string()),
        ..request(ParseMode::Text)
    };
    let one_group = "replyPattern must contain exactly one capture group";
    let nested = "replyPattern must not contain a nested quantifier such as (a+)+";
    for (pattern, message) in [("(a)(b)", one_group), ("(a+)+", nested), ("a", one_group)] {
        let error = refused(&port, &text_with(pattern));
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(error.message, message);
    }
    let only_text = "replyPattern is only valid with parse text";
    let jsonl = StructuredCliRequest {
        reply_pattern: Some("(a)".to_string()),
        ..request(ParseMode::Jsonl)
    };
    assert_eq!(refused(&port, &jsonl).message, only_text);
    let json = StructuredCliRequest {
        reply_pattern: Some("(a)".to_string()),
        json_map: Some(json_map("response")),
        ..request(ParseMode::Json)
    };
    let error = refused(&port, &json);
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, only_text);
    assert_eq!(port.spawn_count(), 0);
}

#[test]
fn t13_structured_cli_pattern_max_len() {
    assert_eq!(reply_pattern_max_length(), 200);
}

#[test]
fn t13_structured_cli_utf8_defaults() {
    let defaults = utf8_env_defaults();
    assert_eq!(defaults.len(), 2);
    assert_eq!(defaults.get("PYTHONUTF8").map(String::as_str), Some("1"));
    assert_eq!(
        defaults.get("PYTHONIOENCODING").map(String::as_str),
        Some("utf-8")
    );
}

#[test]
fn t13_structured_cli_pattern_ok() {
    for pattern in [ANSWER_PATTERN, "(?:a)(b)", "(?<x>a)+"] {
        assert_eq!(reply_pattern_problem(pattern), None);
    }
    assert_eq!(reply_pattern_problem(&grouped(198)), None);
}

#[test]
fn t13_structured_cli_pattern_too_long() {
    let long = grouped(199);
    assert_eq!(long.chars().count(), 201);
    assert_eq!(
        reply_pattern_problem(&long),
        Some(ReplyPatternProblem::TooLong)
    );
}

#[test]
fn t13_structured_cli_pattern_bad_regex() {
    assert_eq!(
        reply_pattern_problem("(a"),
        Some(ReplyPatternProblem::InvalidRegex)
    );
}

#[test]
fn t13_structured_cli_pattern_group_count() {
    for pattern in ["no group here", "(?:a)", "(a)(b)", "(?<x>a)(b)"] {
        assert_eq!(
            reply_pattern_problem(pattern),
            Some(ReplyPatternProblem::CaptureGroupCount)
        );
    }
}

#[test]
fn t13_structured_cli_pattern_nested_quant() {
    for pattern in ["(a+)+", "(.*)*", "(a+)*", "(a|b*){2}", "(?:x+)+(y)"] {
        assert_eq!(
            reply_pattern_problem(pattern),
            Some(ReplyPatternProblem::NestedQuantifier)
        );
    }
}

#[test]
fn t13_structured_cli_pi_default_final_event() {
    let fixture = jl(&pi_records(Some(pi_assistant("pong")), true));
    let port = StayOpenPort {
        fixture: fixture.into_bytes(),
        closed: Arc::new(AtomicBool::new(false)),
        closes: Arc::new(AtomicUsize::new(0)),
    };
    let asked = StructuredCliRequest {
        result_grace_ms: 50,
        ..request(ParseMode::Events)
    };
    let outcome = run_structured_cli(&port, &ChildEnvironment::new(), &asked, &Live, &mut Quiet);
    let result = match outcome {
        Ok(result) => result,
        Err(_) => panic!("the run was expected to settle with a result"),
    };
    assert_eq!(result.status, TurnStatus::Completed);
    assert!(result.reply == Some("pong".to_string()), "reply differs");
    assert!(result.result_grace_expired);
    assert_eq!(port.closes.load(Ordering::SeqCst), 1);
}

#[test]
fn t13_structured_cli_run_spawn_error_code() {
    let long = "a".repeat(40000);
    for code in ["ENOENT", "EACCES", "ENAMETOOLONG"] {
        let port = RecordingPort::new(code);
        let argv = if code == "ENAMETOOLONG" {
            vec![long.clone()]
        } else {
            Vec::new()
        };
        let asked = StructuredCliRequest {
            argv,
            ..request(ParseMode::Jsonl)
        };
        let result = run_with(&port, &ChildEnvironment::new(), &asked);
        assert!(
            failure_of(&result)
                == (
                    TurnStatus::Failed,
                    Some(StructuredFailureReason::SpawnError),
                    None
                ),
            "result differs"
        );
        assert_eq!(result.exit_code, None);
        assert_eq!(result.os_error_code, Some(code.to_string()));
        assert_eq!(port.seen().len(), 1);
    }
}

#[test]
fn t13_structured_cli_run_precancelled() {
    let port = RecordingPort::new("ENOENT");
    let outcome = run_structured_cli(
        &port,
        &ChildEnvironment::new(),
        &request(ParseMode::Jsonl),
        &Cancelled,
        &mut Quiet,
    );
    let result = match outcome {
        Ok(result) => result,
        Err(_) => panic!("the run was expected to settle with a result"),
    };
    assert_eq!(result.status, TurnStatus::Cancelled);
    assert_eq!(port.seen().len(), 0);
}

#[test]
fn t13_structured_cli_run_argv_verbatim() {
    let port = RecordingPort::new("ENOENT");
    let argv = vec![
        "script.mjs".to_string(),
        "-- not an option: {literal}".to_string(),
    ];
    let asked = StructuredCliRequest {
        argv: argv.clone(),
        ..request(ParseMode::Jsonl)
    };
    run_with(&port, &ChildEnvironment::new(), &asked);
    let seen = port.seen();
    assert_eq!(seen.len(), 1);
    assert!(seen[0].argv == argv, "argv differs");
}

#[test]
fn t13_structured_cli_run_wefton_env_withheld() {
    let port = RecordingPort::new("ENOENT");
    let parent = env_of(&[
        ("WEFTON_TOKEN", "parent-secret-value"),
        ("wefton_token", "lower-secret"),
    ]);
    let asked = StructuredCliRequest {
        env: env_of(&[("MOCK_CLI_KIND", "ok")]),
        ..request(ParseMode::Jsonl)
    };
    run_with(&port, &parent, &asked);
    let seen = port.seen();
    assert_eq!(seen.len(), 1);
    let names: Vec<&String> = seen[0].environment.keys().collect();
    assert!(
        names
            .iter()
            .all(|name| !name.to_uppercase().starts_with("WEFTON_"))
    );
    assert_eq!(
        seen[0].environment.get("MOCK_CLI_KIND").map(String::as_str),
        Some("ok")
    );
}

#[test]
fn t13_structured_cli_run_utf8_default_env() {
    let port = RecordingPort::new("ENOENT");
    run_with(&port, &ChildEnvironment::new(), &request(ParseMode::Jsonl));
    let seen = port.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(
        seen[0].environment.get("PYTHONUTF8").map(String::as_str),
        Some("1")
    );
    assert_eq!(
        seen[0]
            .environment
            .get("PYTHONIOENCODING")
            .map(String::as_str),
        Some("utf-8")
    );
}

#[test]
fn t13_structured_cli_run_utf8_parent_kept() {
    let port = RecordingPort::new("ENOENT");
    let parent = env_of(&[("PYTHONUTF8", "0"), ("PYTHONIOENCODING", "cp950")]);
    run_with(&port, &parent, &request(ParseMode::Jsonl));
    let seen = port.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(
        seen[0].environment.get("PYTHONUTF8").map(String::as_str),
        Some("0")
    );
    assert_eq!(
        seen[0]
            .environment
            .get("PYTHONIOENCODING")
            .map(String::as_str),
        Some("cp950")
    );
}

#[test]
fn t13_structured_cli_run_utf8_caller_kept() {
    let port = RecordingPort::new("ENOENT");
    let asked = StructuredCliRequest {
        env: env_of(&[("PYTHONUTF8", "0")]),
        ..request(ParseMode::Jsonl)
    };
    run_with(&port, &ChildEnvironment::new(), &asked);
    let seen = port.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(
        seen[0].environment.get("PYTHONUTF8").map(String::as_str),
        Some("0")
    );
    assert_eq!(
        seen[0]
            .environment
            .get("PYTHONIOENCODING")
            .map(String::as_str),
        Some("utf-8")
    );
}

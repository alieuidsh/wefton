pub use crate::u_c5_transports_g_structured_cli_common;
use u_c5_transports_g_structured_cli_common::*;

#[test]
fn jsonmap_reply_field_cases() {
    for (name, field) in [
        ("x_jsonmap_empty_reply_field", ""),
        ("x_jsonmap_blank_reply_field", "  "),
        ("x_jsonmap_non_ascii_reply_field", "réponse"),
    ] {
        let Err(error) = normalize_json_map(&jv(json!({"replyField": field}))) else {
            panic!("the json map was expected to be refused for case {name}");
        };
        assert_eq!(
            (error.code, error.message),
            (
                ErrorCode::InvalidInput,
                format!("jsonMap: replyField {FIELD_RULE}")
            ),
            "case {name}"
        );
    }
}

#[test]
fn x_jsonmap_empty_object() {
    assert_eq!(
        refusal_of(json!({})),
        (
            ErrorCode::InvalidInput,
            "jsonMap: replyField is required".to_string()
        )
    );
}

#[test]
fn x_jsonmap_unknown_key() {
    assert_eq!(
        refusal_of(json!({"replyField": "response", "extra": 1})),
        (
            ErrorCode::InvalidInput,
            "jsonMap: unknown key extra".to_string()
        )
    );
}

#[test]
fn x_jsonmap_duplicate_ok_values() {
    let map = jv(json!({"replyField": "response", "statusField": "status",
        "okValues": ["OK", "OK"]}));
    let expected = JsonMap {
        status_field: Some("status".to_string()),
        ok_values: Some(vec!["OK".to_string(), "OK".to_string()]),
        ..json_map("response")
    };
    assert_eq!(normalize_json_map(&map), Ok(expected));
}

#[test]
fn x_pattern_empty() {
    assert_eq!(
        reply_pattern_problem(""),
        Some(ReplyPatternProblem::CaptureGroupCount)
    );
}

#[test]
fn x_pattern_blank() {
    assert_eq!(
        reply_pattern_problem("   "),
        Some(ReplyPatternProblem::CaptureGroupCount)
    );
}

#[test]
fn x_pattern_199_chars() {
    let pattern = grouped(197);
    assert_eq!(pattern.chars().count(), 199);
    assert_eq!(reply_pattern_problem(&pattern), None);
}

#[test]
fn x_pattern_200_chars() {
    let pattern = grouped(198);
    assert_eq!(pattern.chars().count(), 200);
    assert_eq!(reply_pattern_problem(&pattern), None);
}

#[test]
fn x_pattern_non_ascii_counts_characters() {
    let pattern = format!("({})", "é".repeat(198));
    assert_eq!(pattern.chars().count(), 200);
    assert!(pattern.len() > 200);
    assert_eq!(reply_pattern_problem(&pattern), None);
}

#[test]
fn x_pattern_duplicate_groups() {
    assert_eq!(
        reply_pattern_problem("(a)(a)"),
        Some(ReplyPatternProblem::CaptureGroupCount)
    );
}

#[test]
fn x_classify_blank_stdout() {
    let result = classify(&exited("  \n \n"), ParseMode::Jsonl);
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
fn x_classify_exit_zero() {
    let result = classify(&exited(&progress_result()), ParseMode::Jsonl);
    assert_eq!(result.status, TurnStatus::Completed);
    assert_eq!(result.exit_code, Some(0));
}

#[test]
fn x_classify_exit_absent() {
    let stdout = jl(&[json!({"type": "result", "text": "answer"})]);
    let result = classify(
        &capture(CaptureOutcome::Exited, None, &stdout),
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
    assert_eq!(result.exit_code, None);
}

#[test]
fn x_classify_non_ascii_reply() {
    let stdout = jl(&[json!({"type": "result", "text": "réponse ✓"})]);
    let result = classify(&exited(&stdout), ParseMode::Jsonl);
    assert_eq!(result.status, TurnStatus::Completed);
    assert_eq!(result.reply, Some("réponse ✓".to_string()));
}

#[test]
fn x_classify_duplicate_result_events() {
    let stdout = jl(&[
        json!({"type": "result", "text": "first"}),
        json!({"type": "result", "text": "second"}),
    ]);
    let result = classify(&exited(&stdout), ParseMode::Jsonl);
    assert_eq!(result.reply, Some("second".to_string()));
}

#[test]
fn x_classify_jsonl_absent_text() {
    let stdout = jl(&[json!({"type": "result"})]);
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
}

#[test]
fn x_classify_text_blank_stdout() {
    let result = classify(&exited("  \n"), ParseMode::Text);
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
fn x_classify_json_without_map() {
    let result = classify(&exited(&answer("SUCCESS", "OK\n")), ParseMode::Json);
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
fn classify_json_reply_field_cases() {
    for (name, status, response, field) in [
        (
            "t13_structured_cli_json_blank_reply",
            "SUCCESS",
            "   ",
            "response",
        ),
        (
            "x_classify_json_empty_reply_field_value",
            "SUCCESS",
            "",
            "response",
        ),
        ("x_classify_json_empty_reply_field", "SUCCESS", "OK\n", ""),
        ("x_classify_json_blank_reply_field", "SUCCESS", "OK\n", "  "),
    ] {
        let result = classify_json(&exited(&answer(status, response)), &json_map(field));
        assert!(
            failure_of(&result)
                == (
                    TurnStatus::Failed,
                    Some(StructuredFailureReason::IncompleteReply),
                    None
                ),
            "result differs for case {name}"
        );
    }
}

#[test]
fn x_classify_json_status_absent() {
    let stdout = "{\"response\":\"OK\"}\n";
    let result = classify_json(&exited(stdout), &status_map(None));
    assert!(
        failure_of(&result)
            == (
                TurnStatus::Failed,
                Some(StructuredFailureReason::ReportedError),
                Some("OK".to_owned())
            ),
        "result differs"
    );
}

#[test]
fn x_classify_json_duplicate_ok_values() {
    let map = status_map(Some(vec!["SUCCESS", "SUCCESS"]));
    let result = classify_json(&exited(&answer("SUCCESS", "OK\n")), &map);
    assert_eq!(result.status, TurnStatus::Completed);
}

#[test]
fn x_classify_json_non_ascii_reply() {
    let result = classify_json(
        &exited(&answer("SUCCESS", "réponse ✓")),
        &json_map("response"),
    );
    assert_eq!(result.reply, Some("réponse ✓".to_string()));
}

#[test]
fn x_classify_pattern_empty() {
    let result = classify_text(&exited("plain\n"), Some(""));
    assert_eq!(result.reply, Some("plain".to_string()));
}

#[test]
fn x_classify_pattern_non_ascii() {
    let result = classify_text(&exited("réponse: é\n"), Some("réponse: (.)"));
    assert_eq!(result.reply, Some("é".to_string()));
}

#[test]
fn x_classify_pattern_invalid_regex_whole_stdout() {
    let result = classify_text(&exited("plain\n"), Some("(a"));
    assert_eq!(result.reply, Some("plain".to_string()));
}

#[test]
fn x_classify_events_default_config_complete() {
    let stdout = jl(&[
        json!({"type": "text", "text": "hi"}),
        json!({"type": "result"}),
    ]);
    let result = classify_events(&exited(&stdout), &event_map());
    assert_eq!(result.status, TurnStatus::Completed);
    assert_eq!(result.reply, Some("hi".to_string()));
}

#[test]
fn x_classify_events_result_is_error() {
    let stdout = jl(&[json!({"type": "result", "text": "hi", "is_error": true})]);
    let result = classify_events(&exited(&stdout), &event_map());
    assert!(
        failure_of(&result)
            == (
                TurnStatus::Failed,
                Some(StructuredFailureReason::ReportedError),
                Some("hi".to_owned())
            ),
        "result differs"
    );
}

#[test]
fn x_classify_events_malformed_line() {
    let stdout = format!(
        "garbage\n{}",
        jl(&[json!({"type": "result", "text": "hi"})])
    );
    let result = classify_events(&exited(&stdout), &event_map());
    assert_eq!(result.status, TurnStatus::Completed);
    assert!(
        result.events[0] == jv(json!({"type": "parse_error", "line": "garbage"})),
        "event differs"
    );
}

#[test]
fn x_classify_events_blank_stdout() {
    let result = classify_events(&exited("\n \n"), &event_map());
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
fn x_classify_events_content_field_replaces() {
    let map = EventMap {
        content_field: Some("content".to_string()),
        ..event_map()
    };
    let stdout = jl(&[
        json!({"type": "text", "content": "one"}),
        json!({"type": "text", "content": "two"}),
        json!({"type": "result"}),
    ]);
    let result = classify_events(&exited(&stdout), &map);
    assert_eq!(result.reply, Some("two".to_string()));
}

#[test]
fn x_classify_events_session_fields_empty() {
    let stdout = jl(&[
        json!({"type": "text", "text": "hi", "sessionId": "ignored"}),
        json!({"type": "result"}),
    ]);
    let result = classify_events(&exited(&stdout), &event_map());
    assert!(result.session_id.is_none(), "session id differs");
}

#[test]
fn x_classify_events_duplicate_session_fields() {
    let map = EventMap {
        session_fields: vec!["sessionId".to_string(), "sessionId".to_string()],
        ..event_map()
    };
    let stdout = jl(&[
        json!({"type": "text", "text": "hi", "sessionId": "s-1"}),
        json!({"type": "result"}),
    ]);
    let result = classify_events(&exited(&stdout), &map);
    assert!(
        result.session_id == Some("s-1".to_string()),
        "session id differs"
    );
}

#[test]
fn x_classify_events_non_ascii() {
    let stdout = jl(&[json!({"type": "result", "text": "réponse ✓"})]);
    let result = classify_events(&exited(&stdout), &event_map());
    assert_eq!(result.reply, Some("réponse ✓".to_string()));
}

#[test]
fn x_classify_pi_aborted() {
    let mut records = pi_records(Some(pi_assistant("pong")), false);
    records.push(json!({"type": "agent_settled", "aborted": true}));
    let result = pi_run(&records, 0);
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
fn x_classify_pi_blank_stdout() {
    let result = classify(&exited(""), ParseMode::Events);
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
fn x_classify_pi_two_assistant_messages() {
    let mut records = pi_records(Some(pi_assistant("first")), true);
    records.insert(3, pi_assistant("second"));
    let result = pi_run(&records, 0);
    assert_eq!(result.reply, Some("second".to_string()));
}

#[test]
fn x_classify_pi_non_ascii() {
    let result = pi_run(&pi_records(Some(pi_assistant("réponse ✓")), true), 0);
    assert_eq!(result.reply, Some("réponse ✓".to_string()));
}

#[test]
fn x_classify_stderr_is_sanitized() {
    let mut run = exited(&progress_result());
    run.stderr_tail = "\u{1b}[31mwarn\u{1b}[0m\r\n".to_string();
    let result = classify(&run, ParseMode::Jsonl);
    assert!(result.stderr_tail == "warn\n", "output differs");
}

#[test]
fn x_exit_failure_stderr_evidence() {
    let mut run = capture(CaptureOutcome::Exited, Some(1), "");
    run.stderr_tail = "Error: invalid api key".to_string();
    let result = classify(&run, ParseMode::Jsonl);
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
    assert!(
        result.stderr_tail == "Error: invalid api key",
        "stderr differs"
    );
}

#[test]
fn x_classify_exit_negative() {
    let stdout = jl(&[json!({"type": "result", "text": "answer"})]);
    let result = classify(
        &capture(CaptureOutcome::Exited, Some(-1), &stdout),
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
    assert_eq!(result.exit_code, Some(-1));
}

#[test]
fn x_classify_json_empty_ok_values() {
    let map = status_map(Some(Vec::new()));
    let result = classify_json(&exited(&answer("SUCCESS", "OK\n")), &map);
    assert!(
        failure_of(&result)
            == (
                TurnStatus::Failed,
                Some(StructuredFailureReason::ReportedError),
                Some("OK\n".to_owned())
            ),
        "result differs"
    );
}

#[test]
fn x_classify_json_non_ascii_field() {
    let result = classify_json(&exited("{\"réponse\":\"OK\"}\n"), &json_map("réponse"));
    assert_eq!(result.status, TurnStatus::Completed);
    assert_eq!(result.reply, Some("OK".to_string()));
}

#[test]
fn x_classify_pattern_blank() {
    let result = classify_text(&exited("a b\n"), Some("  "));
    assert_eq!(result.status, TurnStatus::Completed);
    assert_eq!(result.reply, Some("a b".to_string()));
}

#[test]
fn x_classify_events_empty_type_field() {
    let map = EventMap {
        event_type_field: Some(String::new()),
        ..event_map()
    };
    let stdout = jl(&[json!({"type": "result", "text": "hi"})]);
    let result = classify_events(&exited(&stdout), &map);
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
fn x_classify_events_blank_result_event() {
    let map = EventMap {
        result_event: Some("  ".to_string()),
        ..event_map()
    };
    let stdout = jl(&[json!({"type": "result", "text": "hi"})]);
    let result = classify_events(&exited(&stdout), &map);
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
fn x_jsonmap_single_ok_value() {
    let map = jv(json!({"replyField": "response", "statusField": "status", "okValues": ["OK"]}));
    let expected = JsonMap {
        status_field: Some("status".to_string()),
        ok_values: Some(vec!["OK".to_string()]),
        ..json_map("response")
    };
    assert_eq!(normalize_json_map(&map), Ok(expected));
}

#[test]
fn x_run_pattern_too_long() {
    let port = CountingPort::new();
    let long = StructuredCliRequest {
        reply_pattern: Some(grouped(199)),
        ..request(ParseMode::Text)
    };
    let error = refused(&port, &long);
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "replyPattern must be at most 200 characters");
    assert_eq!(port.spawn_count(), 0);
}

#[test]
fn x_run_json_valid_map_spawns() {
    let port = RecordingPort::new("ENOENT");
    let asked = StructuredCliRequest {
        json_map: Some(json_map("response")),
        ..request(ParseMode::Json)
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
    assert!(spawned_once(&port).argv.is_empty(), "argv differs");
}

#[test]
fn x_run_blank_command_is_spawned() {
    let port = RecordingPort::new("ENOENT");
    let asked = StructuredCliRequest {
        command: "  ".to_string(),
        ..request(ParseMode::Jsonl)
    };
    run_with(&port, &ChildEnvironment::new(), &asked);
    assert_eq!(spawned_once(&port).command, "  ");
}

#[test]
fn x_run_zero_timeout_refused() {
    let port = RecordingPort::new("ENOENT");
    let asked = StructuredCliRequest {
        timeout_ms: 0,
        ..request(ParseMode::Jsonl)
    };
    let outcome = run_structured_cli(&port, &ChildEnvironment::new(), &asked, &Live, &mut Quiet);
    match outcome {
        Err(error) => assert_eq!(error.code, ErrorCode::InvalidInput),
        Ok(_) => panic!("a zero timeout was expected to be refused"),
    }
    assert_eq!(port.seen().len(), 0);
}

#[test]
fn x_run_pattern_199_spawns() {
    let port = RecordingPort::new("ENOENT");
    let asked = StructuredCliRequest {
        reply_pattern: Some(grouped(197)),
        ..request(ParseMode::Text)
    };
    run_with(&port, &ChildEnvironment::new(), &asked);
    assert_eq!(port.seen().len(), 1);
}

#[test]
fn x_run_pattern_200_spawns() {
    let port = RecordingPort::new("ENOENT");
    let asked = StructuredCliRequest {
        reply_pattern: Some(grouped(198)),
        ..request(ParseMode::Text)
    };
    run_with(&port, &ChildEnvironment::new(), &asked);
    assert_eq!(port.seen().len(), 1);
}

#[test]
fn x_run_non_ascii_argv() {
    let port = RecordingPort::new("ENOENT");
    let asked = StructuredCliRequest {
        argv: vec!["réponse ✓".to_string()],
        ..request(ParseMode::Jsonl)
    };
    run_with(&port, &ChildEnvironment::new(), &asked);
    assert!(
        spawned_once(&port).argv == vec!["réponse ✓".to_string()],
        "argv differs"
    );
}

#[test]
fn x_run_duplicate_argv() {
    let port = RecordingPort::new("ENOENT");
    let asked = StructuredCliRequest {
        argv: vec!["a".to_string(), "a".to_string()],
        ..request(ParseMode::Jsonl)
    };
    run_with(&port, &ChildEnvironment::new(), &asked);
    assert!(
        spawned_once(&port).argv == vec!["a".to_string(), "a".to_string()],
        "argv differs"
    );
}

#[test]
fn x_run_parent_env_empty_value() {
    let port = RecordingPort::new("ENOENT");
    let parent = env_of(&[("PYTHONUTF8", "")]);
    run_with(&port, &parent, &request(ParseMode::Jsonl));
    let environment = spawned_once(&port).environment;
    assert_eq!(environment.get("PYTHONUTF8").map(String::as_str), Some(""));
    assert_eq!(
        environment.get("PYTHONIOENCODING").map(String::as_str),
        Some("utf-8")
    );
}

#[test]
fn x_run_parent_env_blank_value() {
    let port = RecordingPort::new("ENOENT");
    let parent = env_of(&[("PYTHONIOENCODING", "  ")]);
    run_with(&port, &parent, &request(ParseMode::Jsonl));
    let environment = spawned_once(&port).environment;
    assert_eq!(
        environment.get("PYTHONIOENCODING").map(String::as_str),
        Some("  ")
    );
    assert_eq!(environment.get("PYTHONUTF8").map(String::as_str), Some("1"));
}

#[test]
fn x_run_parent_env_non_ascii_value() {
    let port = RecordingPort::new("ENOENT");
    let parent = env_of(&[("PYTHONIOENCODING", "é")]);
    run_with(&port, &parent, &request(ParseMode::Jsonl));
    let environment = spawned_once(&port).environment;
    assert_eq!(
        environment.get("PYTHONIOENCODING").map(String::as_str),
        Some("é")
    );
}

#[test]
fn x_copilot_ignores_subagent_after_answer() {
    let stdout = jl(&[
        json!({"type": "assistant.message", "content": "answer"}),
        json!({"event": "assistant.message", "parentToolCallId": "subagent-call",
            "content": "wrong"}),
        json!({"type": "result"}),
    ]);
    let result = classify_events(&exited(&stdout), &copilot_map());
    assert_eq!(result.status, TurnStatus::Completed);
    assert!(result.reply == Some("answer".to_string()), "reply differs");
}

#[test]
fn copilot_child_session_does_not_replace_parent() {
    for (parent, child, result_id, expected) in [
        (Some("P"), json!({"sessionId":"C"}), None, Some("P")),
        (
            Some("P"),
            json!({"data":{"sessionId":"C"}}),
            None,
            Some("P"),
        ),
        (None, json!({"sessionId":"C"}), None, None),
        (None, json!({"sessionId":"C"}), Some("P"), Some("P")),
    ] {
        let stdout = jl(&[
            json!({"type":"assistant.message", "content":"answer", "sessionId":parent}),
            json!({"type":"assistant.message", "parentToolCallId":"child", "content":"wrong", "sessionId":child.get("sessionId"), "data":child.get("data")}),
            json!({"type":"result", "sessionId":result_id}),
        ]);
        let result = classify_events(&exited(&stdout), &copilot_map());
        assert_eq!(result.status, TurnStatus::Completed);
        assert_eq!(result.reply.as_deref(), Some("answer"));
        assert_eq!(result.session_id.as_deref(), expected);
    }
}

#[test]
fn x_run_exact_env_unchanged() {
    let port = RecordingPort::new("ENOENT");
    let asked = StructuredCliRequest {
        exact_env: true,
        env: env_of(&[("A", "1")]),
        ..request(ParseMode::Jsonl)
    };
    run_with(&port, &ChildEnvironment::new(), &asked);
    assert!(
        spawned_once(&port).environment == env_of(&[("A", "1")]),
        "environment differs"
    );
}

#[test]
fn x_jsonmap_explicit_ok_values_control() {
    let input = jv(json!({"replyField": "response", "statusField": "status",
        "okValues": ["SUCCESS"]}));
    let result = normalize_json_map(&input);
    let expected = JsonMap {
        reply_field: "response".to_string(),
        status_field: Some("status".to_string()),
        ok_values: Some(vec!["SUCCESS".to_string()]),
        usage_field: None,
        session_field: None,
    };
    assert!(result == Ok(expected), "map differs");
}

#[test]
fn exit_http_evidence_cases() {
    for (name, tail) in [
        ("x_exit_http_401_evidence", "HTTP 401"),
        ("x_exit_http_429_evidence", "HTTP 429"),
        ("x_exit_http_503_evidence", "HTTP 503"),
    ] {
        let mut run = capture(CaptureOutcome::Exited, Some(1), "");
        run.stderr_tail = tail.to_string();
        let result = classify(&run, ParseMode::Jsonl);
        assert_eq!(result.status, TurnStatus::Failed, "case {name}");
        assert!(
            result.reason == Some(StructuredFailureReason::ExitCode),
            "reason differs for case {name}"
        );
        assert_eq!(result.exit_code, Some(1), "case {name}");
        assert!(result.stderr_tail == tail, "stderr differs for case {name}");
    }
}

#[test]
fn rootfail_oneshot_signal_preserves_the_text_already_answered() {
    let run = capture(
        CaptureOutcome::Signalled("SIGTERM".into()),
        None,
        "answer before exit",
    );
    let result = classify(&run, ParseMode::Text);
    assert_eq!(result.status, TurnStatus::Failed);
    assert_eq!(result.reply.as_deref(), Some("answer before exit"));
    assert_eq!(
        result.reason,
        Some(StructuredFailureReason::Signalled("SIGTERM".into()))
    );
}

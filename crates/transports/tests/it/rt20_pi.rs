use wefton_foundation::core_error::{ErrorCode, JsonValue as J};
use wefton_session_rules::runtime_failure::FailureClass;
use wefton_transports::captured_child::{CaptureOutcome, CaptureResult};
use wefton_transports::pi_pi;
use wefton_transports::structured_cli::{
    ParseMode, StructuredFailureReason as Reason, classify_structured,
};

fn capture(stdout: &str, stderr: &str, exit: i32) -> CaptureResult {
    CaptureResult {
        outcome: CaptureOutcome::Exited,
        exit_code: Some(exit),
        os_error_code: None,
        stdout: stdout.into(),
        stderr_tail: stderr.into(),
        duration_ms: 7,
        result_grace_expired: false,
        cleanup: wefton_execution_ports::bounded_run::BoundedCleanup::VerifiedDead,
    }
}

#[test]
fn rt20_catalog_row_validates() {
    let text = include_str!("../../../../assets/runtimes/runtime_records.json");
    let root: serde_json::Value = serde_json::from_str(text).expect("asset is JSON");
    let profiles = root["profiles"].as_array().expect("profiles array");
    let row = profiles
        .iter()
        .find(|row| row["runtime_id"] == "pi.pi")
        .expect("catalog holds exactly one pi.pi profile row");
    for key in [
        "runtime_id",
        "mode",
        "executable_template",
        "argv_template",
        "cwd_alias",
        "state_dir_ref",
        "sign_in_access",
        "extra_read_roots",
        "extra_write_roots",
        "enumerate_paths",
        "env_fixes",
        "wrapper_choice",
        "nested_sandbox",
        "prompt_input_route",
    ] {
        assert!(row.get(key).is_some(), "row carries {key}");
    }
    assert_eq!(row["sign_in_access"], "none");
    assert!(row.get("sign_in").is_none());
    assert_eq!(row["prompt_input_route"], "stdin");
}

#[test]
fn rt20_arguments_name_the_fixed_session_and_model() {
    let argv = pi_pi::linux_args();
    let after = |flag: &str| argv[argv.iter().position(|arg| arg == flag).unwrap() + 1].clone();
    assert_eq!(after("--session-dir"), pi_pi::PI_GUEST_SESSION_DIR);
    assert_eq!(after("--session-id"), pi_pi::PI_SESSION_ID);
    assert_eq!(after("--model"), pi_pi::PI_MODEL);
    assert_eq!(after("--tools"), pi_pi::TOOLS);
    // The prompt rides stdin; the sandbox shell appends it after `--`.
    assert!(!argv.iter().any(|arg| arg.contains('{')));
}

#[test]
fn rt20_parses_fixture_stream() {
    let stdout = include_str!("fixtures/rt20/assistant-turn.jsonl");
    let result = classify_structured(&capture(stdout, "", 0), ParseMode::Events, None, None, None);
    assert_eq!(
        result.status,
        wefton_contracts::turn_contract::TurnStatus::Completed
    );
    assert_eq!(result.reply.as_deref(), Some("PONG"));
}

#[test]
fn rt20_real_ok_stream_completes_with_reply() {
    let stdout = include_str!("fixtures/pi/pi-ok.jsonl");
    let result = classify_structured(&capture(stdout, "", 0), ParseMode::Events, None, None, None);
    let result = pi_pi::remap_pi_result(result);
    assert_eq!(
        result.status,
        wefton_contracts::turn_contract::TurnStatus::Completed
    );
    assert_eq!(result.reply.as_deref(), Some("DONE"));
    assert_eq!(result.reason, None);
    let usage = wefton_transports::turn_usage::parse_turn_usage(
        result.usage.as_ref().expect("fixture reports usage"),
        None,
        "pi.pi",
    )
    .unwrap();
    assert_eq!(usage.counters.input_count, Some(7));
    assert_eq!(usage.counters.cache_read_count, Some(0));
}

#[test]
fn rt20_usage_sums_turns_and_keeps_missing_cache_unknown() {
    let first = r#"{"type":"turn_end","message":{"role":"assistant","usage":{"input":7,"output":2,"cacheRead":3,"cacheWrite":0,"totalTokens":12}}}"#;
    let second = r#"{"type":"turn_end","message":{"role":"assistant","usage":{"input":5,"output":1,"cacheWrite":0,"totalTokens":6}}}"#;
    let copy = r#"{"type":"message_end","message":{"role":"assistant","usage":{"input":999,"cacheRead":999}}}"#;
    let unfinished = format!("{first}\n{second}\n");
    let partial = pi_pi::remap_pi_result(classify_structured(
        &capture(&unfinished, "", 0),
        ParseMode::Events,
        None,
        None,
        None,
    ));
    assert!(
        partial.usage.is_none(),
        "an unfinished stream must not look like a complete turn"
    );
    let stream = format!("{first}\n{copy}\n{second}\n{{\"type\":\"agent_end\"}}\n");
    let result = pi_pi::remap_pi_result(classify_structured(
        &capture(&stream, "", 0),
        ParseMode::Events,
        None,
        None,
        None,
    ));
    let usage = wefton_transports::turn_usage::parse_turn_usage(
        result.usage.as_ref().unwrap(),
        None,
        "pi.pi",
    )
    .unwrap();
    assert_eq!(usage.counters.input_count, Some(12));
    assert_eq!(usage.counters.output_count, Some(3));
    assert_eq!(usage.counters.cache_read_count, None);
    assert_eq!(usage.counters.cache_write_count, Some(0));
    assert_eq!(usage.counters.total_count, Some(18));
}

#[test]
fn rt20_real_401_fails_in_the_provider_words() {
    let stdout = include_str!("fixtures/pi/pi-401.jsonl");
    let result = classify_structured(&capture(stdout, "", 0), ParseMode::Events, None, None, None);
    let result = pi_pi::remap_pi_result(result);
    assert_eq!(
        result.status,
        wefton_contracts::turn_contract::TurnStatus::Failed
    );
    assert_eq!(result.reply, None);
    assert!(matches!(result.reason, Some(Reason::AuthFailed)));
    assert!(
        result.stderr_tail.contains("401") && result.stderr_tail.contains("stub says 401"),
        "provider words ride the tail: {:?}",
        result.stderr_tail
    );
}

#[test]
fn rt20_real_400_fails_without_retry_signal() {
    let stdout = include_str!("fixtures/pi/pi-400.jsonl");
    let result = classify_structured(&capture(stdout, "", 0), ParseMode::Events, None, None, None);
    let result = pi_pi::remap_pi_result(result);
    assert_eq!(
        result.status,
        wefton_contracts::turn_contract::TurnStatus::Failed
    );
    assert_eq!(result.reply, None);
    assert!(
        result.stderr_tail.contains("stub says 400"),
        "{:?}",
        result.stderr_tail
    );
}

#[test]
fn rt20_real_429_after_pi_retries_is_rate_limited() {
    let stdout = include_str!("fixtures/pi/pi-429.jsonl");
    let result = classify_structured(&capture(stdout, "", 0), ParseMode::Events, None, None, None);
    let result = pi_pi::remap_pi_result(result);
    assert_eq!(
        result.status,
        wefton_contracts::turn_contract::TurnStatus::Failed
    );
    assert_eq!(result.reply, None);
    assert!(matches!(result.reason, Some(Reason::RateLimited)));
    assert!(
        result.stderr_tail.contains("429") && result.stderr_tail.contains("stub says 429"),
        "finalError words ride the tail: {:?}",
        result.stderr_tail
    );
}

#[test]
fn rt20_real_500_after_pi_retries_fails() {
    let stdout = include_str!("fixtures/pi/pi-500.jsonl");
    let result = classify_structured(&capture(stdout, "", 0), ParseMode::Events, None, None, None);
    let result = pi_pi::remap_pi_result(result);
    assert_eq!(
        result.status,
        wefton_contracts::turn_contract::TurnStatus::Failed
    );
    assert_eq!(result.reply, None);
    assert!(
        !matches!(result.reason, Some(Reason::RateLimited)),
        "a 500 is not a rate limit: {:?}",
        result.reason
    );
    assert!(
        result.stderr_tail.contains("stub says 500"),
        "{:?}",
        result.stderr_tail
    );
}

#[test]
fn rt20_remap_keeps_exit_code_and_timeout() {
    let failed = classify_structured(&capture("", "boom", 2), ParseMode::Events, None, None, None);
    assert!(matches!(failed.reason, Some(Reason::ExitCode)));
    let kept = pi_pi::remap_pi_result(failed);
    assert!(matches!(kept.reason, Some(Reason::ExitCode)));
    assert_eq!(
        kept.status,
        wefton_contracts::turn_contract::TurnStatus::Failed
    );
}

#[test]
fn rt20_remap_masks_a_held_key_across_the_cut() {
    use wefton_foundation::redact::remember_scoped_secret;
    // The relay holds the route's key for the turn; the remap masks
    // before it cuts, so a key spanning byte 4000 still cannot leak.
    let key = "rt20-held-route-key-0123456789";
    let _held = remember_scoped_secret(key).unwrap();
    let pad = "w".repeat(3990 - key.len() / 2);
    let words = format!("401: {pad}{key}{pad}");
    let stdout = format!(
        "{{\"type\":\"turn_end\",\"message\":{{\"role\":\"assistant\",\"stopReason\":\"error\",\"errorMessage\":{}}}}}",
        serde_json::to_string(&words).unwrap(),
    );
    let result = classify_structured(
        &capture(&stdout, "", 0),
        ParseMode::Events,
        None,
        None,
        None,
    );
    let result = pi_pi::remap_pi_result(result);
    assert_eq!(
        result.status,
        wefton_contracts::turn_contract::TurnStatus::Failed
    );
    assert!(
        result.stderr_tail.len() <= 4000,
        "{}",
        result.stderr_tail.len()
    );
    assert!(!result.stderr_tail.contains(key), "{}", result.stderr_tail);
    assert!(result.stderr_tail.contains("***"), "{}", result.stderr_tail);
    assert!(result.stderr_tail.contains("401"), "{}", result.stderr_tail);
}

#[test]
fn rt20_recovered_retry_is_a_success_with_the_error_as_a_note() {
    let stdout = include_str!("fixtures/pi/pi-429-recovered.jsonl");
    let result = classify_structured(&capture(stdout, "", 0), ParseMode::Events, None, None, None);
    assert_eq!(
        result.status,
        wefton_contracts::turn_contract::TurnStatus::Completed
    );
    assert_eq!(result.reply.as_deref(), Some("DONE"));
    let result = pi_pi::remap_pi_result(result);
    assert_eq!(
        result.status,
        wefton_contracts::turn_contract::TurnStatus::Completed
    );
    assert_eq!(result.reply.as_deref(), Some("DONE"));
    assert!(
        result.partial_output.contains("429"),
        "the earlier error stays in the stream as a note"
    );
    assert!(
        wefton_transports::turn_usage::parse_turn_usage(
            result.usage.as_ref().unwrap(),
            None,
            "pi.pi"
        )
        .is_none(),
        "a failed attempt does not establish vendor token counts"
    );
}

#[test]
fn rt20_not_logged_in_maps_to_auth_error() {
    let stdout = include_str!("fixtures/rt20/no-api-key.txt");
    let mixed = include_str!("fixtures/rt20/session-header-plus-error.jsonl");
    let result = classify_structured(&capture(stdout, "", 1), ParseMode::Events, None, None, None);
    let result = pi_pi::remap_pi_result(result);
    assert_eq!(result.typed_class, Some(FailureClass::AuthFailed));
    let mixed = classify_structured(&capture(mixed, "", 1), ParseMode::Events, None, None, None);
    assert_eq!(pi_pi::remap_pi_result(mixed).typed_class, None);
    let error = pi_pi::not_logged_in_error();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.details.get("reason"),
        Some(&J::String(pi_pi::CREDENTIAL_ENV_MISSING.into()))
    );
    assert!(!format!("{:?}", error).contains("WEFTON_API_KEY"));
}

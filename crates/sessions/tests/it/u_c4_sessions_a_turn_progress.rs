use wefton_contracts::turn_contract::{TurnEvent, TurnEventKind};
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_foundation::redact::{held_value_registry, redacted_event_value, register_held_value};
use wefton_sessions::turn_progress::{
    HeartbeatSnapshot, StderrProgress, emit_heartbeat, emit_progress, heartbeat_default_s,
    heartbeat_line, heartbeat_max_s, heartbeat_prefix, is_heartbeat_line, stderr_progress,
};

fn snapshot(
    agent: &str,
    elapsed_s: u64,
    events: u64,
    tool_calls: u64,
    last_event_s: u64,
) -> HeartbeatSnapshot {
    HeartbeatSnapshot {
        agent: agent.to_string(),
        elapsed_s,
        events,
        tool_calls,
        last_event_s,
    }
}

fn text_event(turn_id: &str, text: &str) -> TurnEvent {
    TurnEvent {
        turn_id: turn_id.to_string(),
        runtime_session_id: "s-1".to_string(),
        request_message_ids: vec!["m-1".to_string()],
        observed_at: std::time::UNIX_EPOCH + std::time::Duration::from_secs(1),
        event: TurnEventKind::Text {
            text: text.to_string(),
        },
    }
}

fn contains_text(value: &JsonValue, needle: &str) -> bool {
    match value {
        JsonValue::String(text) => text.contains(needle),
        JsonValue::Array(values) => values.iter().any(|value| contains_text(value, needle)),
        JsonValue::Object(values) => values.values().any(|value| contains_text(value, needle)),
        _ => false,
    }
}

struct FailWriter;

impl std::io::Write for FailWriter {
    fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
        Err(std::io::Error::other("boom"))
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Err(std::io::Error::other("boom"))
    }
}

#[test]
fn heartbeat_defaults() {
    assert_eq!(heartbeat_default_s(), 60);
    assert_eq!(heartbeat_max_s(), 3600);
}

#[test]
fn heartbeat_line_format() {
    let got = heartbeat_line(&snapshot("worker one", 61, 12, 3, 4));
    let want = "turn.alive agent=worker_one elapsedS=61 events=12 toolCalls=3 lastEventS=4";
    assert_eq!(got, want);
}

#[test]
fn heartbeat_complete_line() {
    let chunk = "turn.alive agent=a elapsedS=60 events=1 toolCalls=0 lastEventS=0\n";
    let got = stderr_progress("", chunk);
    let want = StderrProgress {
        progress: false,
        rest: String::new(),
    };
    assert_eq!(got, want);
}

#[test]
fn heartbeat_split_line() {
    let first = stderr_progress("", "turn.al");
    let want_first = StderrProgress {
        progress: false,
        rest: "turn.al".to_string(),
    };
    assert_eq!(first, want_first);
    let tail = "ive agent=a elapsedS=60 events=1 toolCalls=0 lastEventS=0\n";
    let second = stderr_progress(first.rest.as_str(), tail);
    let want_second = StderrProgress {
        progress: false,
        rest: String::new(),
    };
    assert_eq!(second, want_second);
}

#[test]
fn heartbeat_partial_output() {
    let got = stderr_progress("", "partial output without a newline");
    let rest_text = "partial output without a newline".to_string();
    let want = StderrProgress {
        progress: true,
        rest: rest_text,
    };
    assert_eq!(got, want);
}

#[test]
fn heartbeat_long_line() {
    let out = stderr_progress("", "x".repeat(70000).as_str());
    assert_eq!(out.rest, "");
    assert!(out.progress);
}

#[test]
fn heartbeat_recognizes_line() {
    let line = "turn.alive agent=a elapsedS=0 events=0 toolCalls=0 lastEventS=0";
    assert!(is_heartbeat_line(line));
}

#[test]
fn heartbeat_rejects_json() {
    assert!(!is_heartbeat_line("{\"event\":\"message.handled\"}"));
}

#[test]
fn heartbeat_rejects_bare_prefix() {
    assert!(!is_heartbeat_line("turn.alive"));
}

#[test]
fn heartbeat_warning_line() {
    let got = stderr_progress("", "warning: slow disk\n");
    let want = StderrProgress {
        progress: true,
        rest: String::new(),
    };
    assert_eq!(got, want);
}

#[test]
fn edge_heartbeat_prefix() {
    assert_eq!(heartbeat_prefix(), "turn.alive ");
}

#[test]
fn edge_heartbeat_max_s() {
    assert_eq!(heartbeat_max_s(), 3600);
}

#[test]
fn edge_heartbeat_line_text_cases() {
    let got_empty = heartbeat_line(&snapshot("", 0, 0, 0, 0));
    let want_empty = "turn.alive agent= elapsedS=0 events=0 toolCalls=0 lastEventS=0";
    assert_eq!(got_empty, want_empty);
    let got_space = heartbeat_line(&snapshot(" ", 1, 2, 3, 4));
    let want_space = "turn.alive agent=_ elapsedS=1 events=2 toolCalls=3 lastEventS=4";
    assert_eq!(got_space, want_space);
    let got_tabs = heartbeat_line(&snapshot("a  b\tc", 5, 6, 7, 8));
    let want_tabs = "turn.alive agent=a_b_c elapsedS=5 events=6 toolCalls=7 lastEventS=8";
    assert_eq!(got_tabs, want_tabs);
    let got_zero = heartbeat_line(&snapshot("plain", 0, 0, 0, 0));
    let want_zero = "turn.alive agent=plain elapsedS=0 events=0 toolCalls=0 lastEventS=0";
    assert_eq!(got_zero, want_zero);
    let got_unicode = heartbeat_line(&snapshot("h\u{e9}llo w\u{f6}rld", 9, 9, 9, 9));
    assert!(got_unicode.starts_with("turn.alive agent=h\u{e9}llo_w\u{f6}rld elapsedS=9"));
    assert!(got_unicode.ends_with("events=9 toolCalls=9 lastEventS=9"));
}

#[test]
fn edge_heartbeat_javascript_whitespace() {
    let line = heartbeat_line(&snapshot("a\u{feff} \u{0085}b", 0, 0, 0, 0));
    assert_eq!(
        line,
        "turn.alive agent=a_\u{0085}b elapsedS=0 events=0 toolCalls=0 lastEventS=0"
    );
}

#[test]
fn edge_is_heartbeat_text_cases() {
    assert!(!is_heartbeat_line(""));
    assert!(!is_heartbeat_line("   "));
    let with_unicode = "turn.alive agent=h\u{e9}llo elapsedS=0 events=0 toolCalls=0 lastEventS=0";
    assert!(is_heartbeat_line(with_unicode));
    assert!(!is_heartbeat_line("h\u{e9}llo"));
}

#[test]
fn edge_stderr_rest_cases() {
    let got_space = stderr_progress(" ", "x\n");
    let want_space = StderrProgress {
        progress: true,
        rest: String::new(),
    };
    assert_eq!(got_space, want_space);
    let got_unicode = stderr_progress("h\u{e9}llo", "\n");
    let want_unicode = StderrProgress {
        progress: true,
        rest: String::new(),
    };
    assert_eq!(got_unicode, want_unicode);
    let below = stderr_progress("y".repeat(65535).as_str(), "");
    assert_eq!(below.rest, "y".repeat(65535));
    assert!(below.progress);
    let at = stderr_progress("y".repeat(65536).as_str(), "");
    assert_eq!(at.rest, "y".repeat(65536));
    assert!(at.progress);
    let above = stderr_progress("y".repeat(65537).as_str(), "");
    assert_eq!(above.rest, "");
    assert!(above.progress);
}

#[test]
fn edge_stderr_non_ascii_bound() {
    let text = "é".repeat(65536);
    let out = stderr_progress("", &text);
    assert_eq!(out.rest, text);
    assert!(out.progress);
    let above = stderr_progress("", &"é".repeat(65537));
    assert_eq!(above.rest, "");
    assert!(above.progress);
}

#[test]
fn edge_stderr_utf16_bound() {
    let at = "\u{1f600}".repeat(32768);
    let kept = stderr_progress("", &at);
    assert_eq!(kept.rest, at);
    let above = stderr_progress("", &"\u{1f600}".repeat(32769));
    assert_eq!(above.rest, "");
    assert!(above.progress);
}

#[test]
fn edge_stderr_chunk_cases() {
    let got_hold = stderr_progress("turn.al", "");
    let want_hold = StderrProgress {
        progress: false,
        rest: "turn.al".to_string(),
    };
    assert_eq!(got_hold, want_hold);
    let got_space = stderr_progress("turn.al", " ");
    let want_space = StderrProgress {
        progress: true,
        rest: "turn.al ".to_string(),
    };
    assert_eq!(got_space, want_space);
    let got_unicode = stderr_progress("", "h\u{e9}llo");
    let want_unicode = StderrProgress {
        progress: true,
        rest: "h\u{e9}llo".to_string(),
    };
    assert_eq!(got_unicode, want_unicode);
    let below = stderr_progress("", "y".repeat(65535).as_str());
    assert_eq!(below.rest, "y".repeat(65535));
    let at = stderr_progress("", "y".repeat(65536).as_str());
    assert_eq!(at.rest, "y".repeat(65536));
}

#[test]
fn edge_stderr_impossible_whitespace_extension() {
    let got = stderr_progress("turn.aliv", " ");
    assert_eq!(
        got,
        StderrProgress {
            progress: true,
            rest: "turn.aliv ".to_string(),
        }
    );
}

#[test]
fn edge_heartbeat_emit_cases() {
    let held = held_value_registry();
    let mut buf = Vec::new();
    let out = emit_heartbeat(&snapshot("", 0, 0, 0, 0), &held, &mut buf);
    assert!(out.is_ok());
    let want_empty = b"turn.alive agent= elapsedS=0 events=0 toolCalls=0 lastEventS=0\n".to_vec();
    assert_eq!(buf, want_empty);
    let mut spaces = Vec::new();
    let out_spaces = emit_heartbeat(&snapshot("a b", 1, 2, 3, 4), &held, &mut spaces);
    assert!(out_spaces.is_ok());
    let want_spaces =
        b"turn.alive agent=a_b elapsedS=1 events=2 toolCalls=3 lastEventS=4\n".to_vec();
    assert_eq!(spaces, want_spaces);
    let mut full = Vec::new();
    let out_full = emit_heartbeat(&snapshot("worker one", 61, 12, 3, 4), &held, &mut full);
    assert!(out_full.is_ok());
    let want_full = b"turn.alive agent=worker_one elapsedS=61 events=12 toolCalls=3 lastEventS=4\n";
    assert_eq!(full, want_full.to_vec());
}

#[test]
fn edge_heartbeat_emit_non_ascii() {
    let held = held_value_registry();
    let mut buf = Vec::new();
    let out = emit_heartbeat(
        &snapshot("h\u{e9}llo w\u{f6}rld", 0, 0, 0, 0),
        &held,
        &mut buf,
    );
    assert!(out.is_ok());
    let got = String::from_utf8(buf).unwrap_or_default();
    let want = heartbeat_line(&snapshot("h\u{e9}llo w\u{f6}rld", 0, 0, 0, 0)) + "\n";
    assert_eq!(got, want);
}

#[test]
fn edge_heartbeat_masks_held() {
    let mut held = held_value_registry();
    register_held_value(&mut held, "secret-abc");
    let mut buf = Vec::new();
    let out = emit_heartbeat(&snapshot("run secret-abc now", 1, 1, 1, 1), &held, &mut buf);
    assert!(out.is_ok());
    let line = String::from_utf8(buf).unwrap_or_default();
    assert!(line.contains("***"));
    assert!(!line.contains("secret-abc"));
}

#[test]
fn edge_heartbeat_write_fails() {
    let held = held_value_registry();
    let mut stderr = FailWriter;
    let out = emit_heartbeat(&snapshot("", 0, 0, 0, 0), &held, &mut stderr);
    assert!(out.is_err());
    if let Err(err) = out {
        assert_eq!(err.code, ErrorCode::IoError);
    }
}

#[test]
fn edge_progress_text_event() {
    let held = held_value_registry();
    let mut seen: Vec<wefton_foundation::redact::RedactedEvent> = Vec::new();
    let out = emit_progress(&text_event("t-1", "hello"), &held, &mut |event| {
        seen.push(event);
    });
    assert!(out.is_ok());
    assert_eq!(seen.len(), 1);
    assert!(matches!(
        redacted_event_value(&seen[0]),
        JsonValue::Object(_)
    ));
}

#[test]
fn edge_progress_empty_ids() {
    let held = held_value_registry();
    let event = TurnEvent {
        turn_id: String::new(),
        runtime_session_id: String::new(),
        request_message_ids: Vec::new(),
        observed_at: std::time::UNIX_EPOCH,
        event: TurnEventKind::Started,
    };
    let mut count = 0;
    let out = emit_progress(&event, &held, &mut |_| {
        count += 1;
    });
    assert!(out.is_ok());
    assert_eq!(count, 1);
}

#[test]
fn edge_progress_empty_request_message_ids() {
    let held = held_value_registry();
    let mut event = text_event("t-1", "hello");
    event.request_message_ids.clear();
    let mut seen = Vec::new();
    let out = emit_progress(&event, &held, &mut |value| seen.push(value));
    assert!(out.is_ok());
    assert_eq!(seen.len(), 1);
    assert!(matches!(
        redacted_event_value(&seen[0]),
        JsonValue::Object(_)
    ));
}

#[test]
fn edge_progress_duplicate_request_message_ids() {
    let held = held_value_registry();
    let mut event = text_event("t-1", "hello");
    event.request_message_ids = vec!["m".to_string(), "m".to_string()];
    let mut seen = Vec::new();
    let out = emit_progress(&event, &held, &mut |value| seen.push(value));
    assert!(out.is_ok());
    assert_eq!(seen.len(), 1);
    assert!(matches!(
        redacted_event_value(&seen[0]),
        JsonValue::Object(_)
    ));
}

#[test]
fn edge_progress_whitespace_text() {
    let held = held_value_registry();
    let mut seen: Vec<wefton_foundation::redact::RedactedEvent> = Vec::new();
    let out = emit_progress(&text_event("t-2", "   "), &held, &mut |event| {
        seen.push(event);
    });
    assert!(out.is_ok());
    assert_eq!(seen.len(), 1);
    assert!(matches!(
        redacted_event_value(&seen[0]),
        JsonValue::Object(_)
    ));
}

#[test]
fn edge_progress_non_ascii_text() {
    let held = held_value_registry();
    let mut seen: Vec<wefton_foundation::redact::RedactedEvent> = Vec::new();
    let out = emit_progress(
        &text_event("t-3", "h\u{e9}llo w\u{f6}rld"),
        &held,
        &mut |event| {
            seen.push(event);
        },
    );
    assert!(out.is_ok());
    assert_eq!(seen.len(), 1);
    assert!(matches!(
        redacted_event_value(&seen[0]),
        JsonValue::Object(_)
    ));
}

#[test]
fn edge_progress_started_kind() {
    let held = held_value_registry();
    let event = TurnEvent {
        turn_id: "t-4".to_string(),
        runtime_session_id: "s-4".to_string(),
        request_message_ids: Vec::new(),
        observed_at: std::time::UNIX_EPOCH,
        event: TurnEventKind::Started,
    };
    let mut seen: Vec<wefton_foundation::redact::RedactedEvent> = Vec::new();
    let out = emit_progress(&event, &held, &mut |sink| {
        seen.push(sink);
    });
    assert!(out.is_ok());
    assert_eq!(seen.len(), 1);
    assert!(matches!(
        redacted_event_value(&seen[0]),
        JsonValue::Object(_)
    ));
}

#[test]
fn edge_progress_masks_held() {
    let mut held = held_value_registry();
    register_held_value(&mut held, "secret-abc");
    let mut seen: Vec<wefton_foundation::redact::RedactedEvent> = Vec::new();
    let out = emit_progress(
        &text_event("t-5", "leak secret-abc here"),
        &held,
        &mut |event| {
            seen.push(event);
        },
    );
    assert!(out.is_ok());
    assert_eq!(seen.len(), 1);
    let value = redacted_event_value(&seen[0]);
    assert!(matches!(value, JsonValue::Object(_)));
    assert!(contains_text(value, "leak *** here"));
    assert!(!contains_text(value, "secret-abc"));
}

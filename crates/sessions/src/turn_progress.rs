#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeartbeatSnapshot {
    pub agent: String,
    pub elapsed_s: u64,
    pub events: u64,
    pub tool_calls: u64,
    pub last_event_s: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StderrProgress {
    pub progress: bool,
    pub rest: String,
}

pub fn heartbeat_default_s() -> u64 {
    60
}

pub fn heartbeat_max_s() -> u64 {
    3600
}

pub fn heartbeat_prefix() -> String {
    "turn.alive ".to_string()
}

pub fn heartbeat_line(snapshot: &crate::turn_progress::HeartbeatSnapshot) -> String {
    let mut name = String::new();
    let mut in_whitespace = false;
    for c in snapshot.agent.chars() {
        let whitespace = matches!(
            c,
            '\u{0009}'..='\u{000d}'
                | '\u{0020}'
                | '\u{00a0}'
                | '\u{1680}'
                | '\u{2000}'..='\u{200a}'
                | '\u{2028}'..='\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
        );
        if whitespace {
            if !in_whitespace {
                name.push('_');
            }
        } else {
            name.push(c);
        }
        in_whitespace = whitespace;
    }
    format!(
        "{}agent={} elapsedS={} events={} toolCalls={} lastEventS={}",
        heartbeat_prefix(),
        name,
        snapshot.elapsed_s,
        snapshot.events,
        snapshot.tool_calls,
        snapshot.last_event_s
    )
}

pub fn is_heartbeat_line(line: &str) -> bool {
    line.starts_with(heartbeat_prefix().as_str())
}

pub fn stderr_progress(rest: &str, chunk_text: &str) -> crate::turn_progress::StderrProgress {
    let combined = format!("{rest}{chunk_text}");
    let mut lines: Vec<&str> = combined.split('\n').collect();
    let tail = lines.pop().unwrap_or_default();
    let complete_progress = lines.iter().any(|line| !is_heartbeat_line(line));
    let tail_progress =
        !tail.is_empty() && !(is_heartbeat_line(tail) || heartbeat_prefix().starts_with(tail));
    let kept = if tail.encode_utf16().count() > 65536 {
        String::new()
    } else {
        tail.to_string()
    };
    crate::turn_progress::StderrProgress {
        progress: complete_progress || tail_progress,
        rest: kept,
    }
}

pub fn emit_heartbeat(
    snapshot: &crate::turn_progress::HeartbeatSnapshot,
    held: &wefton_foundation::redact::HeldValueRegistry,
    stderr: &mut dyn std::io::Write,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let line = wefton_foundation::redact::scrub_secrets(&heartbeat_line(snapshot), held);
    match stderr.write_all(format!("{line}\n").as_bytes()) {
        Ok(()) => Ok(()),
        Err(_) => Err(wefton_foundation::core_error::wefton_error(
            wefton_foundation::core_error::ErrorCode::IoError,
            "heartbeat write failed",
            &std::collections::BTreeMap::new(),
            held,
        )),
    }
}

pub fn emit_progress(
    event: &wefton_contracts::turn_contract::TurnEvent,
    held: &wefton_foundation::redact::HeldValueRegistry,
    on_event: &mut dyn FnMut(wefton_foundation::redact::RedactedEvent),
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let (kind, detail) = match &event.event {
        wefton_contracts::turn_contract::TurnEventKind::Started => {
            ("started", wefton_foundation::core_error::JsonValue::Null)
        }
        wefton_contracts::turn_contract::TurnEventKind::Text { text } => (
            "text",
            wefton_foundation::core_error::JsonValue::String(text.clone()),
        ),
        wefton_contracts::turn_contract::TurnEventKind::ToolStart { activity_id } => (
            "tool_start",
            wefton_foundation::core_error::JsonValue::String(activity_id.clone()),
        ),
        wefton_contracts::turn_contract::TurnEventKind::ToolEnd { activity_id } => (
            "tool_end",
            wefton_foundation::core_error::JsonValue::String(activity_id.clone()),
        ),
        wefton_contracts::turn_contract::TurnEventKind::Progress { detail } => {
            ("progress", detail.clone())
        }
        wefton_contracts::turn_contract::TurnEventKind::Completed { reply } => (
            "completed",
            wefton_foundation::core_error::JsonValue::String(reply.clone()),
        ),
        wefton_contracts::turn_contract::TurnEventKind::Failed { reason } => (
            "failed",
            wefton_foundation::core_error::JsonValue::String(reason.clone()),
        ),
        wefton_contracts::turn_contract::TurnEventKind::PermissionRequest {
            request_id,
            requested_roots,
        } => (
            "permission_request",
            wefton_foundation::core_error::JsonValue::Object({
                let mut map = std::collections::BTreeMap::new();
                map.insert(
                    "request_id".to_string(),
                    wefton_foundation::core_error::JsonValue::String(request_id.clone()),
                );
                map.insert(
                    "requested_roots".to_string(),
                    wefton_foundation::core_error::JsonValue::Array(
                        requested_roots
                            .iter()
                            .map(|root| {
                                wefton_foundation::core_error::JsonValue::String(root.clone())
                            })
                            .collect(),
                    ),
                );
                map
            }),
        ),
    };
    let mut value = std::collections::BTreeMap::new();
    value.insert(
        "turn_id".to_string(),
        wefton_foundation::core_error::JsonValue::String(event.turn_id.clone()),
    );
    value.insert(
        "runtime_session_id".to_string(),
        wefton_foundation::core_error::JsonValue::String(event.runtime_session_id.clone()),
    );
    value.insert(
        "request_message_ids".to_string(),
        wefton_foundation::core_error::JsonValue::Array(
            event
                .request_message_ids
                .iter()
                .map(|id| wefton_foundation::core_error::JsonValue::String(id.clone()))
                .collect(),
        ),
    );
    value.insert(
        "kind".to_string(),
        wefton_foundation::core_error::JsonValue::String(kind.to_string()),
    );
    value.insert("detail".to_string(), detail);
    let redacted = wefton_foundation::redact::redact_for_sink(
        wefton_foundation::redact::RedactionDestination::Ui,
        &wefton_foundation::core_error::JsonValue::Object(value),
        held,
    );
    on_event(redacted);
    Ok(())
}

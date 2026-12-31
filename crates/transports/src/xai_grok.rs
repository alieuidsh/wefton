use wefton_foundation::core_error::JsonValue;

pub const RUNTIME_ID: &str = "xai.grok";

pub fn is_auth_error_text(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("not signed in") || lower.contains("not authenticated")
}

pub fn is_grok_stream(manifest_transport: &JsonValue) -> bool {
    match manifest_transport {
        JsonValue::Object(fields) => {
            matches!(fields.get("executable"), Some(JsonValue::String(exe)) if exe == "grok")
        }
        _ => false,
    }
}

/// Re-read a grok result the way `remap_pi_result` does for pi: grok
/// reports a failed run's cause as a typed `error` event in its stream
/// while stderr may stay empty, so the event's message joins the words
/// source. Structured parsing only: the event kind is the table's
/// `error_event`, the message is one string field, and the choke point
/// below masks task and answer quotes before words are made. Raw stdout
/// and partial output never travel: only this error object does.
pub fn remap_grok_result(
    mut result: crate::structured_cli::StructuredCliResult,
) -> crate::structured_cli::StructuredCliResult {
    use crate::structured_cli::StructuredFailureReason as Reason;
    use wefton_contracts::turn_contract::TurnStatus as Status;
    if result.status == Status::Completed {
        return result;
    }
    if matches!(
        result.reason,
        Some(
            Reason::Timeout
                | Reason::Cancelled
                | Reason::OutputLimit
                | Reason::Signalled(_)
                | Reason::SpawnError
                | Reason::ResumeMissing
        )
    ) {
        return result;
    }
    let mut messages = Vec::new();
    for event in &result.events {
        let JsonValue::Object(fields) = event else {
            continue;
        };
        let is_error =
            matches!(fields.get("type"), Some(JsonValue::String(kind)) if kind == "error");
        if !is_error {
            continue;
        }
        if let Some(JsonValue::String(text)) = fields.get("message")
            && !text.trim().is_empty()
        {
            messages.push(text.clone());
        }
    }
    if messages.is_empty() {
        return result;
    }
    result.typed_class = result.typed_class.or_else(|| {
        use crate::vendor_diagnostic::{Channel, class};
        messages
            .iter()
            .find_map(|line| class("xai.grok", Channel::ErrorEvent, line))
    });
    // Mask before joining: a secret spanning the join would otherwise
    // miss redaction (the relay holds the route's key for the turn, so
    // the empty registry still masks it). The choke point below masks
    // the task and answer quotes and bounds the text.
    let words = wefton_foundation::redact::scrub_secrets(
        &messages.join("\n"),
        &wefton_foundation::redact::held_value_registry(),
    );
    if result.stderr_tail.trim().is_empty() {
        result.stderr_tail = words;
    } else {
        result.stderr_tail.push('\n');
        result.stderr_tail.push_str(&words);
    }
    result
}

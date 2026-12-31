use std::collections::BTreeMap;
use std::sync::Arc;
use wefton_execution_ports::transport::TransportPort;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

pub const CREDENTIAL_ENV_MISSING: &str = "credential_env_missing";

pub const NOT_LOGGED_IN_LINE: &str = "No API key found for the selected model.";

// The seven tools pi 1.10.0 offers under these names; a name it does not know is silently absent.
pub const TOOLS: &str = "+read,+bash,+edit,+write,+grep,+find,+ls";

/// The model name pi is always started with (`--model`). It is the relay's
/// fixed virtual model: the real route (provider and model) rides in the
/// relay mapping on the host, never in the sandbox argv, because the sandbox
/// argument list is fixed before the turn's route is known.
pub const PI_MODEL: &str = "wefton";

/// The loopback port the turn relay's forwarder listens on inside the
/// sandbox. Each turn runs in a fresh network namespace, so a fixed port is
/// always free.
pub const PI_RELAY_PORT: u16 = 41351;

/// The relay socket file inside the agent's pi state dir (host and guest
/// paths agree up to the mount point).
pub const RELAY_SOCKET_NAME: &str = "relay.sock";

/// The guest path of pi's session dir: a dedicated subdir of the agent's
/// pi state dir (the sandbox plan mounts the host state dir at
/// `/var/lib/wefton-state`, the row's `state_destination`). It must be a
/// subdir, not the state dir itself: pi archives a previous same-id
/// session file into `sessions/<cwd>` instead of resuming it when other
/// files (the turn config) share the dir. Sessions survive the turn while
/// the token files beside them are scrubbed.
pub const PI_GUEST_SESSION_DIR: &str = "/var/lib/wefton-state/sessions";

/// The pi session every retained turn of an agent opens. pi's
/// `--session-id` creates the session when it is missing and resumes it
/// otherwise; one fixed id per agent means the second ask continues the
/// first turn's session, and sessions stay for the next turn while the
/// token does not. The id is fixed (not the runner's per-turn id) because
/// the sandbox argument list is fixed before the turn starts.
pub const PI_SESSION_ID: &str = "wefton";

/// The tools of a turn whose work folder is read-only.
pub const PI_READ_TOOLS: &str = "+read,+bash,+grep,+find,+ls";

/// The fixed pi argument list inside the sandbox. It names no prompt: the
/// prompt arrives on stdin and the sandbox shell appends it after `--`. pi
/// resumes its own session file in the state dir, so a continued ask sees the
/// earlier turns.
pub fn linux_args() -> Vec<String> {
    wefton_contracts::runtime_start::linux_argv("pi.pi")
}

fn not_in_first_release(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "not supported in this release".to_string(),
        details: BTreeMap::from([
            ("reason".to_owned(), JsonValue::String(reason.to_owned())),
            (
                "message_zh_tw".to_owned(),
                JsonValue::String("本版本不支援".to_owned()),
            ),
        ]),
    }
}

pub fn installed_pi_oxllm_dispatch(
    _process: Arc<dyn wefton_execution_ports::process::ProcessPort>,
) -> Result<Arc<dyn TransportPort>, WeftonError> {
    Err(not_in_first_release("pi_oxllm_not_in_first_release"))
}

/// Whether a one-shot manifest is the pi one (either the spawned form or
/// the retained form with the fixed Linux argument list).
pub fn is_pi_stream(manifest_transport: &JsonValue) -> bool {
    match manifest_transport {
        JsonValue::Object(fields) => {
            matches!(fields.get("executable"), Some(JsonValue::String(exe)) if exe == "pi")
        }
        _ => false,
    }
}

/// Sum one usage record per completed assistant turn, never the repeated
/// message updates or the agent-end copy of the same messages.
fn pi_turn_usage(output: &str) -> Option<JsonValue> {
    use crate::structured_cli::{lines_of, parse_record, text_at};
    use wefton_foundation::core_error::JsonNumber;
    let mut totals = [Some(0u64); 5];
    let mut found = false;
    let mut ended = false;
    for line in lines_of(output) {
        let record = parse_record(line)?;
        match text_at(&record, "type") {
            Some("agent_end") => {
                ended = true;
                continue;
            }
            Some("agent_start" | "turn_start") => {
                ended = false;
                continue;
            }
            Some("turn_end") => ended = false,
            _ => continue,
        }
        let Some(JsonValue::Object(message)) = record.get("message") else {
            return None;
        };
        if text_at(message, "role") != Some("assistant") {
            continue;
        }
        found = true;
        // Pi emits zero-filled placeholders for failed provider attempts.
        // They do not establish what the provider counted.
        if text_at(message, "stopReason") == Some("error") {
            totals = [None; 5];
            continue;
        }
        let usage = message
            .get("usage")
            .and_then(|value| crate::turn_usage::parse_turn_usage(value, None, "pi.pi"));
        let fields = usage.map(|usage| usage.counters);
        let counts = fields
            .map(|c| {
                [
                    c.input_count,
                    c.output_count,
                    c.cache_read_count,
                    c.cache_write_count,
                    c.total_count,
                ]
            })
            .unwrap_or([None; 5]);
        for (total, count) in totals.iter_mut().zip(counts) {
            *total = total
                .zip(count)
                .and_then(|(a, b)| a.checked_add(b))
                .filter(|n| *n <= 9_007_199_254_740_991);
        }
    }
    if !found || !ended {
        return None;
    }
    let names = ["input", "output", "cacheRead", "cacheWrite", "totalTokens"];
    Some(JsonValue::Object(
        names
            .into_iter()
            .zip(totals)
            .filter_map(|(name, count)| {
                count.map(|count| (name.into(), JsonValue::Number(JsonNumber::Unsigned(count))))
            })
            .collect(),
    ))
}

/// The words of a failed pi run: pi exits 0 for provider failures (401,
/// 403, 400, 429 and 500 after its own retries), so the exit code says
/// nothing and the events must be read. Prefers the final `auto_retry_end`
/// (the verdict after pi's own retries), else the last assistant message
/// whose `stopReason` is `error`. Reads the sanitized partial output line by
/// line like `summarize_pi` does, because the bare-events summary keeps no
/// parsed events.
fn pi_failure_words(partial_output: &str) -> Option<String> {
    use crate::structured_cli::{lines_of, parse_record, text_at};
    let mut retry_end: Option<String> = None;
    let mut assistant_error: Option<String> = None;
    for line in lines_of(partial_output) {
        let Some(record) = parse_record(line) else {
            continue;
        };
        let kind = text_at(&record, "type").unwrap_or("");
        if kind == "auto_retry_end"
            && !matches!(record.get("success"), Some(JsonValue::Bool(true)))
            && let Some(words) = text_at(&record, "finalError")
        {
            retry_end = Some(words.to_owned());
        }
        let mut messages: Vec<&JsonValue> = Vec::new();
        if kind == "turn_end"
            && let Some(message) = record.get("message")
        {
            messages.push(message);
        }
        if kind == "agent_end"
            && let Some(JsonValue::Array(list)) = record.get("messages")
        {
            messages.extend(list.iter());
        }
        for message in messages {
            let JsonValue::Object(fields) = message else {
                continue;
            };
            if text_at(fields, "role") == Some("assistant")
                && text_at(fields, "stopReason") == Some("error")
                && let Some(words) = text_at(fields, "errorMessage")
            {
                assistant_error = Some(words.to_owned());
            }
        }
    }
    retry_end.or(assistant_error)
}

/// The exact table of pi provider codes to their typed class. pi prefixes
/// provider failures with the HTTP status ("429: {json}"): the json's code
/// is the typed value, the number only when there is none. An unknown code
/// is no class, kept for display in the words.
fn pi_provider_class(code: &str) -> Option<wefton_contracts::turn_contract::FailureClass> {
    use wefton_contracts::turn_contract::FailureClass as Class;
    Some(match code {
        "insufficient_quota" | "quota_exceeded" | "usage_limit_exceeded" => Class::QuotaExhausted,
        "invalid_api_key" | "unauthorized" | "authentication_error" | "authentication_failed" => {
            Class::AuthFailed
        }
        "rate_limit_exceeded" | "rate_limited" | "too_many_requests" => Class::RateLimited,
        "overloaded" | "service_unavailable" => Class::Overloaded,
        "model_not_found" | "unknown_model" => Class::ModelNotFound,
        "bad_request" | "invalid_request" | "context_window_exceeded" => Class::BadRequest,
        _ => return None,
    })
}

/// pi's provider error event carries an HTTP status followed by one JSON
/// object. Only the complete encoding can supply a provider class.
fn pi_failure_reason(
    words: &str,
) -> (
    crate::structured_cli::StructuredFailureReason,
    Option<wefton_contracts::turn_contract::FailureClass>,
) {
    use crate::structured_cli::StructuredFailureReason as Reason;
    use wefton_contracts::turn_contract::FailureClass as Class;
    let parse = || {
        let (number, body) = words.split_once(':')?;
        let payload: serde_json::Value = serde_json::from_str(body).ok()?;
        let fields = payload.as_object()?;
        let (reason, fallback) = match number {
            "429" => (Reason::RateLimited, Class::RateLimited),
            "401" | "403" => (Reason::AuthFailed, Class::AuthFailed),
            "400" => (Reason::ReportedError, Class::BadRequest),
            "404" => (Reason::ReportedError, Class::ModelNotFound),
            "503" => (Reason::ReportedError, Class::Overloaded),
            "500" | "502" | "504" => (Reason::ReportedError, Class::ProviderError),
            _ => return None,
        };
        let code = fields
            .get("code")
            .and_then(serde_json::Value::as_str)
            .or_else(|| fields.get("error")?.get("code")?.as_str());
        Some((reason, code.map_or(Some(fallback), pi_provider_class)))
    };
    parse().unwrap_or((Reason::ReportedError, None))
}

/// Re-read a pi result the way `remap_muse_result` does for Muse: transport
/// failures (time-out, cancel, spawn, a non-zero exit) keep the generic
/// verdict, but an exit-0 run whose events carry a failure becomes Failed
/// with the provider's own words. The words ride `stderr_tail` because that
/// is the channel `send` appends to the turn reason (scrubbed and bounded
/// there); stdout is where pi puts them and stderr stays empty.
pub fn remap_pi_result(
    mut result: crate::structured_cli::StructuredCliResult,
) -> crate::structured_cli::StructuredCliResult {
    use crate::structured_cli::StructuredFailureReason as Reason;
    use wefton_contracts::turn_contract::TurnStatus as Status;
    result.usage = pi_turn_usage(&result.partial_output);
    if result.exit_code == Some(1)
        && result.stderr_tail.is_empty()
        && let Some(class) = crate::vendor_diagnostic::class(
            "pi.pi",
            crate::vendor_diagnostic::Channel::StartupStdout,
            &result.partial_output,
        )
    {
        result.reason = Some(Reason::AuthFailed);
        result.typed_class = Some(class);
        result.stderr_tail = result.partial_output.clone();
        return result;
    }
    if matches!(
        result.reason,
        Some(
            Reason::SpawnError
                | Reason::Timeout
                | Reason::ResumeMissing
                | Reason::Cancelled
                | Reason::OutputLimit
                | Reason::Signalled(_)
        )
    ) {
        return result;
    }
    if result.status == Status::Completed {
        // The last word stands: a retry that worked is a success, and the
        // earlier error stays a note in the stream, never the verdict.
        return result;
    }
    let Some(words) = pi_failure_words(&result.partial_output) else {
        return result;
    };
    let (reason, typed) = pi_failure_reason(&words);
    // Mask before cutting: a secret spanning the cut would otherwise miss
    // redaction (the relay holds the route's key for the turn, so the
    // empty registry still masks it). A provider may answer with a page;
    // the turn reason is capped downstream, and the full stream stays in
    // the partial output.
    let words = wefton_foundation::redact::scrub_secrets(
        &words,
        &wefton_foundation::redact::held_value_registry(),
    );
    let mut capped = words;
    if capped.len() > 4000 {
        let mut end = 4000;
        while !capped.is_char_boundary(end) {
            end -= 1;
        }
        capped.truncate(end);
    }
    result.reason = Some(reason);
    result.typed_class = typed;
    result.stderr_tail = capped;
    result.status = Status::Failed;
    result
}

pub fn not_logged_in_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: "pi.pi API key is not configured".to_owned(),
        details: BTreeMap::from([(
            "reason".to_owned(),
            JsonValue::String(CREDENTIAL_ENV_MISSING.to_owned()),
        )]),
    }
}

#[cfg(test)]
mod pi_code_tests {
    use super::*;
    use wefton_contracts::turn_contract::FailureClass as Class;

    #[test]
    fn provider_code_is_the_typed_value() {
        let (reason, typed) = pi_failure_reason("429: {\"code\":\"insufficient_quota\"}");
        assert!(matches!(
            reason,
            crate::structured_cli::StructuredFailureReason::RateLimited
        ));
        assert_eq!(typed, Some(Class::QuotaExhausted));
        let (_, typed) = pi_failure_reason("401: {\"error\":{\"code\":\"invalid_api_key\"}}");
        assert_eq!(typed, Some(Class::AuthFailed));
    }

    #[test]
    fn number_counts_only_without_a_code() {
        let (_, typed) = pi_failure_reason("429: overloaded, try later");
        assert_eq!(typed, None);
        let (_, typed) = pi_failure_reason("401: nope");
        assert_eq!(typed, None);
        let (reason, typed) = pi_failure_reason("boom");
        assert!(matches!(
            reason,
            crate::structured_cli::StructuredFailureReason::ReportedError
        ));
        assert_eq!(typed, None);
    }

    #[test]
    fn unknown_code_is_no_class() {
        // An unknown code present is no class, kept for display.
        let (_, typed) = pi_failure_reason("429: {\"code\":\"frobnicate\"}");
        assert_eq!(typed, None);
        // Null is absent: no code, so the number counts.
        let (_, typed) = pi_failure_reason("429: {\"code\":null}");
        assert_eq!(
            typed,
            Some(wefton_contracts::turn_contract::FailureClass::RateLimited)
        );
    }
}

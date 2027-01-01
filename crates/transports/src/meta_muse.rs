use serde_json::Value as Json;
use wefton_foundation::core_error::JsonValue;

pub fn muse_runtime_id() -> &'static str {
    "meta.muse"
}

pub use wefton_contracts::meta_muse_session::{
    is_valid_session_uuid, new_session_uuid, parse_session_jsonl_usage,
};

/// The Linux retained-launch argv for one chosen pair, as `muse exec`
/// takes it (`--model`, `--reasoning-effort`, level names verbatim).
/// The model is the program's own id, made only by the one resolver.
/// A `None` model renders no `--model` flag; a `None` effort renders
/// no `--reasoning-effort` flag. The vendor's own default decides.
pub fn linux_args(
    prompt_file: &str,
    model: Option<&wefton_contracts::wire_model::WireModelId>,
    effort: Option<&str>,
) -> Vec<String> {
    linux_args_with_session(prompt_file, model, effort, None, false)
}

/// Same as [`linux_args`], optionally pinning `--session-id <uuid>` and
/// on-launch context compaction flags when resuming a conversation to compact.
pub fn linux_args_with_session(
    prompt_file: &str,
    model: Option<&wefton_contracts::wire_model::WireModelId>,
    effort: Option<&str>,
    session_id: Option<&str>,
    compact: bool,
) -> Vec<String> {
    let (model, effort) = bound_pair(model, effort);
    let mut argv = wefton_contracts::runtime_start::fill(
        wefton_contracts::runtime_start::linux_argv("meta.muse"),
        &[
            ("{prompt_file}", Some(prompt_file)),
            ("{model}", model.as_deref()),
            ("{effort}", effort.as_deref()),
            ("{session_id}", session_id),
        ],
    );
    if compact && session_id.is_some() {
        argv.extend([
            "--context-compaction-strategy".to_owned(),
            "summary-preserved-suffix/v1".to_owned(),
            "--context-compaction-soft-threshold".to_owned(),
            "0.15".to_owned(),
            "--context-compaction-hard-threshold".to_owned(),
            "0.25".to_owned(),
        ]);
    }
    argv
}

/// The bound pair a launch serves: a blank or `runtime-default` model
/// stays unnamed (no `--model` flag); a `None` effort stays `None`.
/// The outer spawn, the turn manifest, and the retained binding check
/// all read this one function, so an old binding is never used with
/// other values.
pub fn bound_pair(
    model: Option<&wefton_contracts::wire_model::WireModelId>,
    effort: Option<&str>,
) -> (Option<String>, Option<String>) {
    let model = model
        .filter(|model| !model.trim().is_empty() && model.as_str() != "runtime-default")
        .map(|model| model.as_str().to_owned());
    let effort = effort
        .filter(|effort| !effort.trim().is_empty())
        .map(str::to_owned);
    (model, effort)
}

pub fn is_muse_stream(output: &JsonValue) -> bool {
    match output {
        JsonValue::Object(fields) => {
            matches!(fields.get("format"), Some(JsonValue::String(format)) if format == "events")
                && matches!(
                    fields.get("measurement_source"),
                    Some(JsonValue::String(source)) if source == "turn_json_stream"
                )
        }
        _ => false,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MuseStartupError {
    MissingCredentials,
    NotLoggedIn,
}

pub fn classify_muse_startup(text: &str) -> Option<MuseStartupError> {
    if text.contains("missing meta credentials") {
        Some(MuseStartupError::MissingCredentials)
    } else if text.contains("not logged in") {
        Some(MuseStartupError::NotLoggedIn)
    } else {
        None
    }
}

#[derive(Clone, PartialEq)]
pub struct MuseStreamOutcome {
    pub reply: Option<String>,
    pub terminal_error: Option<String>,
    pub usage: Option<JsonValue>,
    pub reported_model: Option<String>,
    pub session_id: Option<String>,
    pub run_id: Option<String>,
    pub complete: bool,
    pub reported_error: bool,
    pub rate_limited: bool,
}

impl std::fmt::Debug for MuseStreamOutcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MuseStreamOutcome")
            .field("reply", &format_args!("<redacted>"))
            .field("terminal_error", &format_args!("<redacted>"))
            .field("usage", &format_args!("<redacted>"))
            .field("reported_model", &self.reported_model)
            .field("session_id", &self.session_id)
            .field("run_id", &self.run_id)
            .field("complete", &self.complete)
            .field("reported_error", &self.reported_error)
            .field("rate_limited", &self.rate_limited)
            .finish()
    }
}

/// Detect provider context-length overflow on Muse's error channels (never on a completed reply).
pub fn is_context_too_long(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "context_length_exceeded",
        "context_window_exceeded",
        "maximum context length",
        "prompt is too long",
        "too many tokens",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

pub(crate) fn to_json(value: Json) -> JsonValue {
    match value {
        Json::Null => JsonValue::Null,
        Json::Bool(flag) => JsonValue::Bool(flag),
        Json::Number(n) => JsonValue::Number(match (n.as_u64(), n.as_i64()) {
            (Some(unsigned), _) => wefton_foundation::core_error::JsonNumber::from_u64(unsigned),
            (None, Some(signed)) => wefton_foundation::core_error::JsonNumber::from_i64(signed),
            _ => wefton_foundation::core_error::JsonNumber::Float(n.as_f64().unwrap_or(0.0)),
        }),
        Json::String(text) => JsonValue::String(text),
        Json::Array(items) => JsonValue::Array(items.into_iter().map(to_json).collect()),
        Json::Object(map) => {
            JsonValue::Object(map.into_iter().map(|(k, v)| (k, to_json(v))).collect())
        }
    }
}

fn payload_text(record: &serde_json::Map<String, Json>, path: &[&str]) -> Option<String> {
    let mut value: &Json = record.get(path[0])?;
    for key in &path[1..] {
        value = value.get(key)?;
    }
    match value {
        Json::String(text) if !text.is_empty() => Some(text.clone()),
        _ => None,
    }
}

pub fn classify_muse_stream(stdout: &str) -> MuseStreamOutcome {
    use wefton_foundation::output_sanitize::{
        CsiPattern, OscNewline, OutputSanitizeOptions, sanitize_output_text,
    };
    let sanitize = || OutputSanitizeOptions {
        csi_pattern: CsiPattern::Output,
        osc_newline: OscNewline::Span,
    };
    let mut reply = String::new();
    let mut terminal_error: Option<String> = None;
    let mut usage = None;
    let mut reported_model = None;
    let mut session_id = None;
    let mut run_id = None;
    let mut complete = false;
    let mut reported_error = false;
    let mut rate_limited = false;
    for line in stdout
        .split('\n')
        .map(str::trim)
        .filter(|line| !line.is_empty())
    {
        let Json::Object(record) = serde_json::from_str::<Json>(line).unwrap_or(Json::Null) else {
            continue;
        };
        if session_id.is_none()
            && payload_text(&record, &["stream", "kind"]).as_deref() == Some("session")
            && let Some(id) = payload_text(&record, &["stream", "id"])
            && is_valid_session_uuid(&id)
        {
            session_id = Some(id);
        }
        if run_id.is_none()
            && let Some(id) = payload_text(&record, &["payload", "run_stream", "id"])
        {
            run_id = Some(id);
        }
        let kind = record
            .get("payload")
            .and_then(|payload| payload.get("kind"))
            .and_then(|kind| kind.as_str());
        match kind {
            Some("run_output_delta") => {
                if let Some(text) = payload_text(&record, &["payload", "text"]) {
                    reply.push_str(&sanitize_output_text(&text, &sanitize()));
                }
            }
            Some("run_terminal") => {
                reported_model = payload_text(&record, &["payload", "model_id"]);
                match payload_text(&record, &["payload", "terminal"]).as_deref() {
                    Some("completed") => {
                        if reply.trim().is_empty()
                            && let Some(text) = payload_text(&record, &["payload", "text"])
                        {
                            reply = sanitize_output_text(&text, &sanitize());
                        }
                        complete = true;
                    }
                    Some("rate_limit_exceeded") => {
                        reported_error = true;
                        rate_limited = true;
                        let err = payload_text(&record, &["payload", "text"])
                            .or_else(|| payload_text(&record, &["payload", "reason"]));
                        if let Some(text) = err {
                            terminal_error = Some(sanitize_output_text(&text, &sanitize()));
                        }
                    }
                    _ => {
                        reported_error = true;
                        let err = payload_text(&record, &["payload", "text"])
                            .or_else(|| payload_text(&record, &["payload", "reason"]));
                        if let Some(text) = err {
                            terminal_error = Some(sanitize_output_text(&text, &sanitize()));
                        }
                    }
                }
            }
            Some("run_usage") => {
                if let Some(Json::Object(payload)) = record.get("payload") {
                    let converted: JsonValue = to_json(Json::Object(payload.clone()));
                    usage = Some(converted);
                }
            }
            _ => {}
        }
    }
    MuseStreamOutcome {
        reply: if reply.trim().is_empty() {
            None
        } else {
            Some(reply)
        },
        terminal_error,
        usage,
        reported_model,
        session_id,
        run_id,
        complete,
        reported_error,
        rate_limited,
    }
}

pub fn remap_muse_result(
    mut result: crate::structured_cli::StructuredCliResult,
) -> crate::structured_cli::StructuredCliResult {
    use crate::structured_cli::StructuredFailureReason as Reason;
    use crate::vendor_diagnostic::{Channel, class, diagnostic_at};
    use wefton_contracts::turn_contract::{FailureClass, TurnStatus};
    let outcome = classify_muse_stream(&result.partial_output);
    result.reply = outcome.reply;
    result.usage_model = outcome.reported_model;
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
    // Check only the vendor program's error channel and failed terminal line,
    // never the model's reply or a completed turn's text.
    let now = std::time::SystemTime::now();
    // A turn that ended with its answer is not used up, whatever the program
    // logged on the way.
    let answered = result.exit_code == Some(0)
        && outcome.complete
        && !outcome.reported_error
        && result.reply.is_some();
    let quota_diag = outcome
        .terminal_error
        .as_deref()
        .and_then(|err| diagnostic_at("meta.muse", Channel::ErrorEvent, err, now))
        .filter(|diag| diag.class == FailureClass::QuotaExhausted)
        .or_else(|| {
            diagnostic_at(
                "meta.muse",
                Channel::StartupStderr,
                &result.stderr_tail,
                now,
            )
            .filter(|diag| diag.class == FailureClass::QuotaExhausted)
        })
        .or_else(|| {
            (result.exit_code != Some(0) && result.reply.is_none() && result.stderr_tail.is_empty())
                .then(|| {
                    diagnostic_at(
                        "meta.muse",
                        Channel::StartupStdout,
                        &result.partial_output,
                        now,
                    )
                })
                .flatten()
                .filter(|diag| diag.class == FailureClass::QuotaExhausted)
        });
    if let Some(diag) = quota_diag.filter(|_| !answered) {
        result.status = TurnStatus::Failed;
        result.reason = Some(Reason::RateLimited);
        result.typed_class = Some(FailureClass::QuotaExhausted);
        result.quota_reset_at = diag.reset_at;
        if let Some(err) = outcome.terminal_error.as_deref()
            && !err.is_empty()
            && !result.stderr_tail.contains(err)
        {
            if !result.stderr_tail.is_empty() {
                result.stderr_tail.push('\n');
            }
            result.stderr_tail.push_str(err);
        }
        return result;
    }
    if outcome.rate_limited {
        // The stream's typed terminal value names the rate limit; the
        // stderr words stay for the one table to read when untyped.
        result.status = TurnStatus::Failed;
        result.reason = Some(Reason::RateLimited);
        result.typed_class = Some(FailureClass::RateLimited);
        return result;
    }
    if !answered
        && (outcome
            .terminal_error
            .as_deref()
            .is_some_and(is_context_too_long)
            || is_context_too_long(&result.stderr_tail))
    {
        result.status = TurnStatus::Failed;
        result.reason = Some(Reason::Classified("context_too_long".into()));
        result.typed_class = Some(FailureClass::BadRequest);
        if let Some(err) = outcome.terminal_error.as_deref()
            && !err.is_empty()
            && !result.stderr_tail.contains(err)
        {
            if !result.stderr_tail.is_empty() {
                result.stderr_tail.push('\n');
            }
            result.stderr_tail.push_str(err);
        }
        return result;
    }
    if !answered {
        let words = outcome
            .terminal_error
            .as_deref()
            .unwrap_or(&result.stderr_tail);
        let lower = words.to_ascii_lowercase();
        let denied = ["not available", "not found", "access denied"];
        if lower.contains("model")
            && (denied.iter().any(|s| lower.contains(s))
                || lower.contains("not have access")
                || lower.contains("not authorized")
                || lower.contains("model_not_found"))
        {
            result.stderr_tail = words.to_owned();
            result.status = TurnStatus::Failed;
            result.reason = Some(Reason::Classified("model_not_found".into()));
            result.typed_class = Some(FailureClass::ModelNotFound);
            return result;
        }
    }
    if result.exit_code != Some(0) {
        if result.reply.is_none() {
            let (channel, diagnostic) = if result.stderr_tail.is_empty() {
                (Channel::StartupStdout, &result.partial_output)
            } else {
                (Channel::StartupStderr, &result.stderr_tail)
            };
            if let Some(kind) = class("meta.muse", channel, diagnostic) {
                result.typed_class = Some(kind);
                result.stderr_tail = "muse usage: not logged in: run `muse login` first".into();
            }
        }
        return result;
    }
    result.usage = outcome.usage;
    if outcome.reported_error || !outcome.complete || result.reply.is_none() {
        result.status = TurnStatus::Failed;
        result.reason = Some(Reason::IncompleteReply);
        return result;
    }
    result.status = TurnStatus::Completed;
    result.reason = None;
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_marker_needs_events_and_measurement() {
        let yes = JsonValue::Object(
            [
                ("format".into(), JsonValue::String("events".into())),
                (
                    "measurement_source".into(),
                    JsonValue::String("turn_json_stream".into()),
                ),
            ]
            .into(),
        );
        assert!(is_muse_stream(&yes));
        let no_format = JsonValue::Object(
            [(
                "measurement_source".into(),
                JsonValue::String("turn_json_stream".into()),
            )]
            .into(),
        );
        assert!(!is_muse_stream(&no_format));
        assert!(!is_muse_stream(&JsonValue::Null));
    }

    #[test]
    fn startup_errors_match_probe_text_only() {
        assert_eq!(
            classify_muse_startup("missing meta credentials: run `muse login` first"),
            Some(MuseStartupError::MissingCredentials)
        );
        assert_eq!(
            classify_muse_startup("muse usage: not logged in: run `muse login` first"),
            Some(MuseStartupError::NotLoggedIn)
        );
        assert_eq!(classify_muse_startup("Error: 429 rate limited"), None);
    }

    #[test]
    fn quotahold_muse_answered_turn_is_not_failed_by_a_stderr_line() {
        use crate::structured_cli::StructuredCliResult;
        use wefton_contracts::turn_contract::{CleanupStatus, TurnStatus};
        let stdout = format!(
            "{}\n{}\n",
            serde_json::json!({"payload": {"kind": "run_output_delta", "text": "done"}}),
            serde_json::json!({"payload": {"kind": "run_terminal", "terminal": "completed"}})
        );
        let res = remap_muse_result(StructuredCliResult {
            status: TurnStatus::Completed,
            exit_code: Some(0),
            os_error_code: None,
            reply: None,
            partial_output: stdout,
            stderr_tail: "retrying: API error 429: Subscription quota exhausted.".into(),
            events: Vec::new(),
            duration_ms: 1,
            reason: None,
            typed_class: None,
            quota_reset_at: None,
            usage: None,
            usage_model: None,
            usage_model_ambiguous: false,
            session_id: None,
            result_grace_expired: false,
            cleanup: CleanupStatus::VerifiedStopped,
        });
        assert_eq!(res.status, TurnStatus::Completed);
        assert_eq!(res.typed_class, None);
        assert_eq!(res.reply.as_deref(), Some("done"));
    }

    #[test]
    fn quotahold_muse_f11_terminal_and_stderr_and_answer_quote() {
        use crate::structured_cli::{StructuredCliResult, StructuredFailureReason as Reason};
        use wefton_contracts::turn_contract::{CleanupStatus, FailureClass, TurnStatus};
        let f11 = "run ended with Failed: API error 429 [request_id=dccb9503-1a54-4e36-809d-4ffa13e19824]: Subscription quota exhausted. Your usage window resets at 2026-12-28T00:00:00Z. (rate_limit_error)";
        let expected_reset =
            wefton_foundation::runtime_time::parse_iso_time("2026-12-28T00:00:00Z");
        let base = |partial: &str, stderr: &str, exit: Option<i32>| StructuredCliResult {
            status: TurnStatus::Failed,
            exit_code: exit,
            os_error_code: None,
            reply: None,
            partial_output: partial.into(),
            stderr_tail: stderr.into(),
            events: Vec::new(),
            duration_ms: 1,
            reason: Some(Reason::IncompleteReply),
            typed_class: None,
            quota_reset_at: None,
            usage: None,
            usage_model: None,
            usage_model_ambiguous: false,
            session_id: None,
            result_grace_expired: false,
            cleanup: CleanupStatus::VerifiedStopped,
        };
        // 1. Failed run_terminal carrying the exact F11 line.
        let term = serde_json::json!({
            "payload": {"kind": "run_terminal", "model_id": "muse-spark-1.3", "terminal": "failed", "text": f11}
        })
        .to_string();
        let res = remap_muse_result(base(&term, "", Some(0)));
        assert_eq!(res.typed_class, Some(FailureClass::QuotaExhausted));
        assert_eq!(res.quota_reset_at, expected_reset);
        assert!(res.reply.is_none(), "failed terminal text is not a reply");
        assert!(res.stderr_tail.contains("Subscription quota exhausted"));

        // 2. Last line of stderr after unrelated sandbox noise.
        let noisy = format!(
            "needs access to create user namespaces\nSSH configuration projection omitted\n{f11}\n"
        );
        let res = remap_muse_result(base("", &noisy, Some(1)));
        assert_eq!(res.typed_class, Some(FailureClass::QuotaExhausted));
        assert_eq!(res.quota_reset_at, expected_reset);

        // 3. muse exec text form on stderr.
        let text_form = "agent loop failed: model failed: API error 429 [request_id=abc]: Subscription quota exhausted. Your usage window resets at 2026-12-28T00:00:00Z.";
        let res = remap_muse_result(base("", text_form, Some(1)));
        assert_eq!(res.typed_class, Some(FailureClass::QuotaExhausted));
        assert_eq!(res.quota_reset_at, expected_reset);

        for quote in [format!("previous failure: {f11}"), format!("> {text_form}")] {
            let terminal = serde_json::json!({
                "payload": {"kind": "run_terminal", "terminal": "failed", "text": quote}
            })
            .to_string();
            for result in [base(&terminal, "", Some(0)), base("", &quote, Some(1))] {
                let res = remap_muse_result(result);
                assert_eq!(res.typed_class, None);
                assert_eq!(res.quota_reset_at, None);
            }
        }

        // 4. Worker whose ANSWER quotes the exact F11 line is NOT held.
        let quoted_ok = format!(
            "{}\n{}\n",
            serde_json::json!({"payload": {"kind": "run_output_delta", "text": f11}}),
            serde_json::json!({"payload": {"kind": "run_terminal", "model_id": "muse-spark-1.3", "terminal": "completed", "text": f11}})
        );
        let res = remap_muse_result(base(&quoted_ok, "", Some(0)));
        assert_eq!(res.status, TurnStatus::Completed);
        assert_eq!(res.typed_class, None);
        assert_eq!(res.quota_reset_at, None);
        assert_eq!(res.reply.as_deref(), Some(f11));

        // 5. Failed turn whose draft answer quotes the F11 line is NOT held.
        let quoted_draft = format!(
            "{}\n{}\n",
            serde_json::json!({"payload": {"kind": "run_output_delta", "text": f11}}),
            serde_json::json!({"payload": {"kind": "run_terminal", "model_id": "muse-spark-1.3", "terminal": "failed", "text": "unrelated failure"}})
        );
        let res = remap_muse_result(base(&quoted_draft, "unrelated stderr", Some(1)));
        assert_eq!(res.typed_class, None);
        assert_eq!(res.quota_reset_at, None);
    }
}

#[cfg(test)]
mod launch_effort_tests {
    #[test]
    fn linux_argv_serves_the_chosen_pair_verbatim() {
        use wefton_contracts::wire_model::WireModelId;
        let id =
            |model: &str| WireModelId::resolve("meta.muse", &[], Some(model)).expect("resolves");
        // Every level the program advertises reaches its flag exactly
        // as written.
        for level in [
            "none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra",
        ] {
            let argv = super::linux_args("p", Some(&id("muse-spark-1.3")), Some(level));
            let at = argv.iter().position(|arg| arg == "--model").expect("model");
            assert_eq!(argv.get(at + 1).map(String::as_str), Some("muse-spark-1.3"));
            let at = argv
                .iter()
                .position(|arg| arg == "--reasoning-effort")
                .expect("effort");
            assert_eq!(argv.get(at + 1).map(String::as_str), Some(level), "{level}");
        }
        for model in ["", "  "] {
            let argv = super::linux_args("p", Some(&id(model)), Some("high"));
            assert!(
                !argv.iter().any(|arg| arg == "--model"),
                "a blank model writes no --model: {argv:?}"
            );
        }
        let unnamed = super::linux_args("p", None, None);
        assert!(!unnamed.iter().any(|arg| arg == "--model"));
        assert!(!unnamed.iter().any(|arg| arg == "--reasoning-effort"));
        // No level passes no `--reasoning-effort` flag.
        let argv = super::linux_args("p", Some(&id("muse-spark-1.3")), None);
        assert!(!argv.iter().any(|arg| arg == "--reasoning-effort"));
        let argv = super::linux_args("p", Some(&id("muse-spark-1.3")), Some(""));
        assert!(!argv.iter().any(|arg| arg == "--reasoning-effort"));
    }

    #[test]
    fn session_uuid_validation_and_generation() {
        let a = super::new_session_uuid();
        let b = super::new_session_uuid();
        assert_ne!(a, b);
        assert!(super::is_valid_session_uuid(&a), "{a}");
        assert!(super::is_valid_session_uuid(&b), "{b}");
        assert_eq!(a.as_bytes()[14], b'4', "UUIDv4 version nibble: {a}");
        assert!(
            matches!(a.as_bytes()[19], b'8' | b'9' | b'a' | b'b'),
            "RFC 4122 variant nibble: {a}"
        );
        assert!(!super::is_valid_session_uuid("not-a-uuid"));
        assert!(!super::is_valid_session_uuid(
            "01a2bea5-8ad3-7f72-8595-b6b18492e19"
        ));
    }

    #[test]
    fn linux_args_with_session_handles_none_resume_and_compact() {
        let none = super::linux_args_with_session("p", None, None, None, false);
        assert!(!none.iter().any(|a| a == "--session-id"));
        assert!(!none.iter().any(|a| a == "--context-compaction-strategy"));

        let sid = "11111111-2222-4333-8444-555555555555";
        let resumed = super::linux_args_with_session("p", None, None, Some(sid), false);
        let at = resumed.iter().position(|a| a == "--session-id").unwrap();
        assert_eq!(resumed.get(at + 1).map(String::as_str), Some(sid));
        assert!(!resumed.iter().any(|a| a == "--context-compaction-strategy"));

        let compacted = super::linux_args_with_session("p", None, None, Some(sid), true);
        let at = compacted
            .iter()
            .position(|a| a == "--context-compaction-strategy")
            .unwrap();
        assert_eq!(
            compacted.get(at + 1).map(String::as_str),
            Some("summary-preserved-suffix/v1")
        );
    }

    #[test]
    fn parse_session_jsonl_usage_picks_latest_run_and_handles_truncated_utf8() {
        let mut bytes = concat!(
            r#"{"payload_type":"runtime.session","payload":{"run_id":"r1","event":{"kind":"model_completed","model":"muse-old","usage":{"input_tokens":10,"output_tokens":2}}}}"#,
            "\n",
            r#"{"payload_type":"runtime.session","payload":{"run_id":"r2","event":{"kind":"model_completed","model":"muse-wonder-1.0","usage":{"input_tokens":100,"cached_tokens":40,"output_tokens":12,"reasoning_tokens":5}}}}"#,
            "\n",
            r#"{"payload_type":"runtime.session","payload":{"run_id":"r2","event":{"kind":"model_completed","model":"muse-wonder-1.0","usage":{"input_tokens":50,"cached_tokens":30,"output_tokens":8,"reasoning_tokens":3}}}}"#,
            "\n"
        )
        .as_bytes()
        .to_vec();
        bytes.extend_from_slice(&[0xe2, 0x9c]); // truncated trailing utf-8
        let usage = super::parse_session_jsonl_usage(&bytes, None).unwrap();
        assert_eq!(usage.model.as_deref(), Some("muse-wonder-1.0"));
        assert_eq!(usage.counters.input_count, Some(150));
        assert_eq!(usage.counters.cache_read_count, Some(70));
        assert_eq!(usage.counters.output_count, Some(20));
        assert_eq!(usage.reasoning_count, Some(8));
        assert_eq!(usage.requests, Some(2));
    }

    #[test]
    fn context_too_long_classification_and_stream_ids() {
        assert!(super::is_context_too_long(
            "prompt is too long: max context length exceeded"
        ));
        assert!(!super::is_context_too_long("network timeout"));
        let sid = "01a2bea5-8ad3-7f72-8595-b6b18492e19a";
        let stream = format!(
            "{{\"stream\":{{\"kind\":\"session\",\"id\":\"{sid}\"}},\"payload\":{{\"run_stream\":{{\"id\":\"run_42\"}}}}}}\n\
             {{\"kind\":\"error\",\"message\":\"context window exceeded\"}}\n"
        );
        let outcome = super::classify_muse_stream(&stream);
        assert_eq!(outcome.session_id.as_deref(), Some(sid));
        assert_eq!(outcome.run_id.as_deref(), Some("run_42"));
    }
}

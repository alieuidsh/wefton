use std::time::Duration;
use wefton_contracts::usage_records::UsageLaunchContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

pub struct UsageSourceCommand<'a> {
    pub executable: &'a str,
    pub args: &'a [String],
    pub stdin: &'a [String],
    pub until: Option<&'a str>,
    pub runtime: &'a str,
    pub digest: Option<&'a str>,
    pub turn: Option<&'a wefton_contracts::usage_records::UsageTurn>,
}

pub trait UsageSourcePort: Send + Sync {
    fn launch(
        &self,
        context: &UsageLaunchContext,
        command: &UsageSourceCommand<'_>,
        credential_reference: Option<&str>,
        timeout: Duration,
    ) -> Result<String, WeftonError>;
}

pub struct BackendUsageSource<'a> {
    pub backend: &'a dyn wefton_execution_ports::isolation_backend::IsolationBackend,
}

fn has_nul(text: &str) -> bool {
    text.as_bytes().contains(&0)
}

impl UsageSourcePort for BackendUsageSource<'_> {
    fn launch(
        &self,
        context: &UsageLaunchContext,
        command: &UsageSourceCommand<'_>,
        credential_reference: Option<&str>,
        timeout: Duration,
    ) -> Result<String, WeftonError> {
        if has_nul(&context.launch_context_ref)
            || has_nul(&context.effective_os_identity)
            || has_nul(command.executable)
            || command.args.iter().any(|arg| has_nul(arg))
            || command.stdin.iter().any(|line| has_nul(line))
            || credential_reference.is_some_and(has_nul)
            || context.access_requirements.iter().any(|req| has_nul(req))
        {
            return Err(error(
                ErrorCode::InvalidInput,
                "usage_source_context_invalid",
            ));
        }
        let mut parts = context.launch_context_ref.split(':');
        let (project_id, runtime_id) = match (parts.next(), parts.next()) {
            (Some("wefton-usage-launch"), Some(project)) => (
                project.to_string(),
                parts
                    .next()
                    .filter(|runtime| !runtime.is_empty())
                    .unwrap_or(command.runtime)
                    .to_string(),
            ),
            _ => {
                return Err(error(
                    ErrorCode::Unsupported,
                    "usage_scoped_launcher_unavailable",
                ));
            }
        };
        let timeout_ms = u64::try_from(timeout.as_millis())
            .unwrap_or(45_000)
            .clamp(1, 45_000);
        let request = wefton_execution_ports::isolation_backend::UsageQueryLaunchRequest {
            project_id,
            runtime_id,
            launch_context_ref: context.launch_context_ref.clone(),
            effective_os_identity: context.effective_os_identity.clone(),
            executable: command.executable.to_string(),
            args: command.args.to_vec(),
            stdin: command.stdin.to_vec(),
            credential_reference: credential_reference.map(str::to_string),
            access_requirements: context.access_requirements.clone(),
            timeout_ms,
            until: command.until.map(str::to_string),
            executable_digest: command.digest.map(str::to_string),
            turn: command.turn.cloned(),
        };
        self.backend.run_usage_query(&request)
    }
}

pub fn launch_usage_source(
    port: &dyn UsageSourcePort,
    context: &UsageLaunchContext,
    command: &UsageSourceCommand<'_>,
    credential_reference: Option<&str>,
) -> Result<String, WeftonError> {
    launch_usage_source_with_timeout(
        port,
        context,
        command,
        credential_reference,
        Duration::from_secs(45),
    )
}

pub fn launch_usage_source_with_timeout(
    port: &dyn UsageSourcePort,
    context: &UsageLaunchContext,
    command: &UsageSourceCommand<'_>,
    credential_reference: Option<&str>,
    timeout: Duration,
) -> Result<String, WeftonError> {
    if context.effective_os_identity.is_empty()
        || context.launch_context_ref.is_empty()
        || command.executable.is_empty()
        || credential_reference != context.credential_reference.as_deref()
        || credential_reference == Some("")
    {
        return Err(error(
            ErrorCode::InvalidInput,
            "usage_source_context_invalid",
        ));
    }
    let bounded = timeout
        .min(Duration::from_secs(45))
        .max(Duration::from_millis(1));
    let output = port
        .launch(context, command, credential_reference, bounded)
        .map_err(|err| {
            if let Some(JsonValue::String(reason)) = err.details.get("reason")
                && is_probe_contention_reason(reason)
            {
                // The source was not asked because a probe or sign-in
                // already runs: the caller goes away without recording
                // a failure of the vendor.
                return error(err.code, reason);
            }
            let reason = if err.code == ErrorCode::Unsupported {
                "usage_scoped_launcher_unavailable"
            } else if matches!(
                err.details.get("reason"),
                Some(JsonValue::String(r)) if r == "usage_source_timed_out"
            ) {
                "usage_source_timed_out"
            } else {
                "usage_source_launch_failed"
            };
            let mut safe = error(err.code, reason);
            if reason == "usage_source_launch_failed" {
                safe.details
                    .insert("cause".into(), JsonValue::String(launch_cause(&err)));
            }
            safe
        })?;

    if credential_reference.is_some_and(|reference| output.contains(reference)) {
        return Err(error(
            ErrorCode::IntegrityFailure,
            "usage_source_output_unsafe",
        ));
    }
    Ok(output)
}

// Only fixed codes cross the launcher boundary. Backend text and arbitrary details can
// include paths, command output or the credential reference.
fn launch_cause(err: &WeftonError) -> String {
    let field = |name: &str| match err.details.get(name) {
        Some(JsonValue::String(value)) => value.as_str(),
        _ => "",
    };
    let reason = match field("reason") {
        "launch_deadline" => match field("stage") {
            stage @ ("oneshot_image" | "oneshot_acquire" | "oneshot_sweep" | "oneshot_grants"
            | "oneshot_red_list" | "oneshot_window" | "oneshot_audit"
            | "oneshot_spawn" | "oneshot_job" | "oneshot_create" | "oneshot_resume"
            | "red_list" | "window_ledger") => return format!("launch_deadline:{stage}"),
            _ => "launch_deadline".into(),
        },
        code @ ("exclusive_use_not_held"
        | "session_station_unsafe"
        | "window_ledger_busy"
        | "window_ledger_damaged"
        | "window_ledger_unavailable"
        | "red_list_ledger_busy"
        | "red_list_scan_failed"
        | "red_list_scan_limit"
        | "red_list_mask_limit"
        | "red_list_cleanup_incomplete"
        | "red_list_object_changed"
        | "red_list_unenforceable"
        | "red_list_unenforced"
        | "oneshot_job_not_empty"
        | "oneshot_owner_remove"
        | "oneshot_identity_retire"
        | "oneshot_output_exceeded"
        | "oneshot_stopped_at_marker"
        | "usage_source_nonzero_exit"
        | "usage_source_not_signed_in"
        | "usage_source_service_too_old"
        | "usage_source_route_cannot_show"
        | "usage_source_output_unsafe"
        | "usage_tls_roots_unwritable"
        | "runtime_identity_changed") => code.into(),
        _ => wefton_foundation::core_error::error_code_text(err.code),
    };
    match field("usage_phase") {
        phase @ ("login" | "trust_roots" | "image" | "acquire" | "execute" | "close") => {
            format!("{phase}:{reason}")
        }
        _ => reason,
    }
}

/// Whether a launcher reason means the source was not asked because
/// another probe of the runtime, its sign-in, or its probe lock already
/// runs. Never a failure of the vendor; never recorded as one.
pub fn is_probe_contention_reason(reason: &str) -> bool {
    matches!(
        reason,
        "usage_probe_running" | "usage_probe_sign_in_running" | "usage_probe_lock_unavailable"
    )
}

fn error(code: ErrorCode, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: "Scoped usage launcher is unavailable".into(),
        details: std::collections::BTreeMap::from([(
            "reason".into(),
            JsonValue::String(reason.into()),
        )]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct FakePort {
        reply: Mutex<Result<String, WeftonError>>,
    }
    impl UsageSourcePort for FakePort {
        fn launch(
            &self,
            context: &UsageLaunchContext,
            command: &UsageSourceCommand<'_>,
            reference: Option<&str>,
            timeout: Duration,
        ) -> Result<String, WeftonError> {
            assert_eq!(context.effective_os_identity, "fixture-user");
            assert_eq!(command.executable, "reader");
            assert_eq!(command.args, ["query"]);
            assert_eq!(command.stdin, ["request"]);
            assert!(reference == context.credential_reference.as_deref());
            assert_eq!(timeout, Duration::from_secs(45));
            self.reply.lock().unwrap().clone()
        }
    }

    #[test]
    fn diagnostic_allows_only_known_causes_and_stages() {
        let cause = |phase: &str, reason: &str, stage: &str| {
            launch_cause(&WeftonError {
                code: ErrorCode::Conflict,
                message: "private".into(),
                details: [
                    ("usage_phase".into(), JsonValue::String(phase.into())),
                    ("reason".into(), JsonValue::String(reason.into())),
                    ("stage".into(), JsonValue::String(stage.into())),
                ]
                .into(),
            })
        };
        assert_eq!(
            cause("login", "exclusive_use_not_held", ""),
            "login:exclusive_use_not_held"
        );
        assert_eq!(
            cause("execute", "session_station_unsafe", ""),
            "execute:session_station_unsafe"
        );
        assert_eq!(
            cause("acquire", "window_ledger_busy", ""),
            "acquire:window_ledger_busy"
        );
        assert_eq!(
            cause("close", "oneshot_job_not_empty", ""),
            "close:oneshot_job_not_empty"
        );
        assert_eq!(
            cause("execute", "launch_deadline", "oneshot_spawn"),
            "launch_deadline:oneshot_spawn"
        );
        assert_eq!(
            cause("private", "launch_deadline", "private"),
            "launch_deadline"
        );
        assert_eq!(cause("private", "private", "private"), "CONFLICT");
    }

    #[test]
    fn probe_contention_keeps_its_reason_across_the_launcher() {
        use std::collections::BTreeMap;
        for reason in [
            "usage_probe_running",
            "usage_probe_sign_in_running",
            "usage_probe_lock_unavailable",
        ] {
            assert!(is_probe_contention_reason(reason));
            let port = FakePort {
                reply: Mutex::new(Err(WeftonError {
                    code: ErrorCode::Unsupported,
                    message: "private".into(),
                    details: BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
                })),
            };
            let context = UsageLaunchContext {
                effective_os_identity: "fixture-user".into(),
                launch_context_ref: "context".into(),
                credential_reference: None,
                access_requirements: vec![],
            };
            let args = vec!["query".into()];
            let stdin = vec!["request".into()];
            let command = UsageSourceCommand {
                executable: "reader",
                args: &args,
                stdin: &stdin,
                until: None,
                runtime: "",
                digest: None,
                turn: None,
            };
            let error = launch_usage_source_with_timeout(
                &port,
                &context,
                &command,
                None,
                Duration::from_secs(45),
            )
            .unwrap_err();
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String(reason.into())),
                "{error:?}"
            );
        }
        assert!(!is_probe_contention_reason(
            "usage_scoped_launcher_unavailable"
        ));
    }

    #[test]
    fn launcher_forwards_context_and_suppresses_reference_and_error_text() {
        let marker = "fixture-sensitive-marker";
        let context = UsageLaunchContext {
            effective_os_identity: "fixture-user".into(),
            launch_context_ref: "context".into(),
            credential_reference: Some(marker.into()),
            access_requirements: vec![],
        };
        let args = vec!["query".into()];
        let stdin = vec!["request".into()];
        let command = UsageSourceCommand {
            executable: "reader",
            args: &args,
            stdin: &stdin,
            until: None,
            runtime: "",
            digest: None,
            turn: None,
        };
        let port = FakePort {
            reply: Mutex::new(Ok("safe result".into())),
        };
        assert_eq!(
            launch_usage_source(&port, &context, &command, Some(marker)).unwrap(),
            "safe result"
        );
        *port.reply.lock().unwrap() = Ok(marker.into());
        let err = launch_usage_source(&port, &context, &command, Some(marker)).unwrap_err();
        assert!(!format!("{err:?}").contains(marker));
        *port.reply.lock().unwrap() = Err(WeftonError {
            code: ErrorCode::IoError,
            message: marker.into(),
            details: Default::default(),
        });
        let err = launch_usage_source(&port, &context, &command, Some(marker)).unwrap_err();
        assert!(!format!("{err:?}").contains(marker));
        assert_eq!(err.code, ErrorCode::IoError);
        assert_eq!(
            launch_usage_source(&port, &context, &command, None)
                .unwrap_err()
                .code,
            ErrorCode::InvalidInput
        );
    }
}

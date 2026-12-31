use wefton_feature_ports::{commands::GlobalContext, sessions::SessionService};
use wefton_foundation::core_error::WeftonError;

pub fn session(
    argv: &[String],
    context: &GlobalContext,
    sessions: &dyn SessionService,
    on_event: &mut dyn FnMut(wefton_foundation::redact::RedactedEvent),
) -> Result<String, WeftonError> {
    let exit_code = if cfg!(all(target_os = "linux", feature = "stall-zero-a"))
        && argv.get(1).is_some_and(|op| op == "run")
        && argv.iter().any(|arg| arg == "--dispatch")
    {
        dispatch_claim(argv, context, sessions, on_event)?
    } else {
        super::session_dispatch::dispatch(argv, context, sessions, on_event)?
    };
    Ok(serde_json::json!({
        "command": "session",
        "subcommand": argv.get(1).map_or("", String::as_str),
        "ok": exit_code == 0,
        "exit_code": exit_code,
    })
    .to_string())
}

fn dispatch_claim(
    argv: &[String],
    context: &GlobalContext,
    sessions: &dyn SessionService,
    on_event: &mut dyn FnMut(wefton_foundation::redact::RedactedEvent),
) -> Result<i32, WeftonError> {
    use wefton_sessions::session_command::{
        ParsedSessionCommand, dispatch_session_command_with_id, parse_session_command,
    };
    let invalid = || WeftonError {
        code: wefton_foundation::core_error::ErrorCode::InvalidInput,
        message: "invalid session dispatch selector".into(),
        details: Default::default(),
    };
    if argv.first().is_none_or(|group| group != "session") {
        return Err(invalid());
    }
    let mut args = Vec::new();
    let mut dispatch = None;
    let mut items = argv[1..].iter();
    while let Some(arg) = items.next() {
        if arg == "--dispatch" {
            if dispatch.is_some() {
                return Err(invalid());
            }
            dispatch = Some(
                items
                    .next()
                    .filter(|id| !id.is_empty() && !id.starts_with("--"))
                    .ok_or_else(invalid)?
                    .as_str(),
            );
        } else {
            args.push(arg.clone());
        }
    }
    let mut command = parse_session_command(&args)?;
    let ParsedSessionCommand::Run(options) = &mut command else {
        return Err(invalid());
    };
    if options
        .data_dir
        .as_ref()
        .is_some_and(|root| root != &context.data_dir)
    {
        return Err(invalid());
    }
    if options.project.is_none() {
        options.project.clone_from(&context.project);
    }
    if options.actor.is_none() {
        options.actor.clone_from(&context.actor);
    }
    super::session_dispatch::check_quota_override(options, context)?;
    dispatch_session_command_with_id(&command, sessions, on_event, dispatch)
}

pub(crate) fn collect(
    argv: &[String],
    context: &GlobalContext,
    sessions: &dyn SessionService,
) -> Result<(String, Vec<wefton_foundation::redact::RedactedEvent>), WeftonError> {
    let mut events = Vec::new();
    let outcome = session(argv, context, sessions, &mut |event| events.push(event))?;
    Ok((outcome, events))
}

pub(crate) fn write_outcome(
    out: &mut dyn std::io::Write,
    outcome: &str,
    events: &[wefton_foundation::redact::RedactedEvent],
) -> Result<wefton_cli::cli_output::ExitCode, WeftonError> {
    use wefton_cli::cli_output::ExitCode;
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    let io_failure = |_: std::io::Error| WeftonError {
        code: ErrorCode::IoError,
        message: "Session output could not be written / 無法寫入工作階段輸出".into(),
        details: [("reason".into(), JsonValue::String("io_error".into()))].into(),
    };
    for event in events {
        writeln!(
            out,
            "{}",
            wefton_storage::st_audit_log::canonical_json(
                wefton_foundation::redact::redacted_event_value(event)
            )
        )
        .map_err(io_failure)?;
    }
    writeln!(out, "{outcome}").map_err(io_failure)?;
    let exit = serde_json::from_str::<serde_json::Value>(outcome)
        .ok()
        .and_then(|value| value["exit_code"].as_i64());
    Ok(if exit == Some(0) {
        ExitCode::Success
    } else {
        ExitCode::RuntimeFailure
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use wefton_feature_ports::sessions::{SessionHostOutcome, SessionHostRequest};
    use wefton_foundation::core_error::ErrorCode;

    fn refuse<T>() -> Result<T, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unused fixture operation".into(),
            details: Default::default(),
        })
    }
    macro_rules! unused {
        ($(fn $name:ident($($arg:ident: $ty:ty),*) -> $ret:ty;)*) => {
            $(fn $name(&self, $($arg: $ty),*) -> Result<$ret, WeftonError> {
                let _ = ($($arg,)*);
                refuse()
            })*
        };
    }
    #[derive(Default)]
    struct Fake {
        requests: Mutex<Vec<SessionHostRequest>>,
        fail: bool,
    }
    use wefton_contracts::{platform_tree_records as ptr, turn_contract as tc};
    use wefton_feature_ports::sessions as se;
    use wefton_foundation::core_error::JsonValue;
    impl SessionService for Fake {
        fn run_host(
            &self,
            request: &SessionHostRequest,
        ) -> Result<SessionHostOutcome, WeftonError> {
            self.requests.lock().unwrap().push(request.clone());
            if self.fail {
                refuse()
            } else {
                Ok(SessionHostOutcome::default())
            }
        }
        unused! {
            fn session_command(_c: &se::SessionCommand) -> ();
            fn start_turn(_r: &tc::TurnRequest, _e: &mut dyn FnMut(tc::TurnEvent)) -> tc::TurnResult;
            fn cancel_turn(_r: &tc::CancellationRequest) -> tc::CloseResult;
            fn close_session(_r: &tc::CloseRequest) -> tc::CloseResult;
            fn assemble_prompt(_s: &str) -> se::PromptAssembly;
            fn claim_work(_i: &ptr::WorkIdentity) -> ptr::WorkClaimResult;
            fn latest_event(_p: &str) -> wefton_contracts::usage_outcome_records::UsageLifecycleEvent;
            fn run_durations(_p: &str, _r: &[String]) -> Vec<se::RunDuration>;
            fn ask_agent(_r: &se::AskRequest) -> se::AskHandle;
            fn begin_ask(_r: &se::AskRequest) -> se::AskHandle;
            fn run_status(_r: &str) -> se::RunRecord;
            fn wait_run(_r: &str, _t: std::time::Duration) -> se::RunRecord;
            fn agent_runs(_a: Option<&str>, _p: Option<&str>, _f: Option<&str>, _x: Option<&str>, _y: bool, _r: Option<&str>) -> Vec<se::RunListRow>;
            fn request_status(_p: &str, _r: &str) -> JsonValue;
            fn stop_session(_a: &str, _x: &str, _p: Option<&str>, _g: Option<std::time::Duration>, _f: bool) -> JsonValue;
            fn runner_status(_p: &str, _a: &str) -> JsonValue;
        }
    }

    fn context() -> GlobalContext {
        GlobalContext {
            data_dir: "/selected".into(),
            data_source: "test".into(),
            actor: Some("human:test".into()),
            project: Some("p1".into()),
            json_output: true,
            platform: "linux".into(),
        }
    }
    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    #[test]
    fn r8_handler_routes_to_run_host() {
        let fake = Fake::default();
        let out = session(
            &args(&["session", "run", "--agent", "a1", "--once", "--write"]),
            &context(),
            &fake,
            &mut |_| {},
        )
        .unwrap();
        let requests = fake.requests.lock().unwrap();
        assert_eq!(requests.len(), 1, "exactly one run_host");
        assert!(requests[0].once && requests[0].write);
        assert_eq!(requests[0].agent, "a1");
        assert_eq!(requests[0].actor.as_deref(), Some("human:test"));
        assert_eq!(requests[0].project.as_deref(), Some("p1"));
        let json: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(json["ok"], true);
        assert_eq!(json["exit_code"], 0);
    }

    #[test]
    fn r8_handler_refusal_has_no_success_output() {
        let fake = Fake {
            fail: true,
            ..Fake::default()
        };
        let error = session(
            &args(&["session", "run", "--agent", "a1", "--once"]),
            &context(),
            &fake,
            &mut |_| {},
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert_eq!(fake.requests.lock().unwrap().len(), 1);
        let bad = session(&args(&["status"]), &context(), &fake, &mut |_| {}).unwrap_err();
        assert_eq!(bad.code, ErrorCode::InvalidInput);
    }
}

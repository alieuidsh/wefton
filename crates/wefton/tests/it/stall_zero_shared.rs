//! ACCEPTANCE:

use std::io::Write;
use std::time::Duration;
use wefton_cli::cli_output::ExitCode;
use wefton_cli::command_registry::OutputHandler;
use wefton_contracts::stall_zero::*;
use wefton_feature_ports::commands::{CommandRegistry, GlobalContext};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_state_ports::stall_zero::{
    DispatchFinalizer, DispatchLedger, EVENTS, FinishChanges, insert,
};
use wefton_state_ports::store::StorePort;
use wefton_storage::st_store::{FileStoreOptions, open_file_store};

fn check_route(
    args: &[String],
    _: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    out.write_all(args.join(" ").as_bytes()).unwrap();
    Ok(ExitCode::Success)
}

#[test]
fn stall_zero_shared_routes_reach_bound_handlers() {
    let handlers: &[(&str, OutputHandler)] = &[
        ("resource", check_route),
        ("result", check_route),
        ("runner", check_route),
    ];
    for route in ["resource require", "result ack", "runner watchdog"] {
        let args: Vec<String> = route.split_whitespace().map(str::to_owned).collect();
        let context = GlobalContext {
            data_dir: Default::default(),
            data_source: "none".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: "linux".into(),
        };
        let registry =
            wefton_cli::compose::installed_command_registry(context.clone(), check_route, handlers)
                .unwrap();
        assert!(
            registry
                .commands()
                .iter()
                .any(|spec| spec.group == args[0] && spec.subcommands.contains(&args[1]))
        );
        let mut output = Vec::new();
        let mut errors = Vec::new();
        let code = wefton_cli::compose::run_installed_command_with_handlers(
            &args,
            context,
            check_route,
            handlers,
            &mut output,
            &mut errors,
        )
        .unwrap_or_else(|error| panic!("{route}: {}", error.cause.message));
        assert_eq!(code, ExitCode::Success, "{route}");
        assert_eq!(output, route.as_bytes());
        assert!(errors.is_empty());
    }
}

#[test]
fn stall_zero_shared_guest_context_is_unbound() {
    let args = ["resource", "require", "windows-build"].map(str::to_owned);
    let context = wefton::context_command::resolve_installed_context(&args).unwrap();
    assert!(context.data_dir.as_os_str().is_empty());
    assert_eq!(context.data_source, "none");
    assert_eq!(context.project, None);
    assert_eq!(context.actor, None);
    for suffix in [
        vec!["--data-dir", "/host/state"],
        vec!["--data-dir=/host/state"],
    ] {
        let mut args = args.to_vec();
        args.extend(suffix.into_iter().map(str::to_owned));
        let error = wefton::context_command::resolve_installed_context(&args).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
    }
}

#[cfg(all(target_os = "linux", not(feature = "stall-zero-a")))]
#[test]
fn stall_zero_shared_installed_guest_refuses_without_host_context() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("context.json"), "unreadable context").unwrap();
    let output = crate::harness::ext::wefton_command()
        .args(["resource", "require", "windows-build"])
        .env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("WEFTON_DATA_DIR", root.path())
        .env("WEFTON_ACTOR", "invalid-ambient-actor")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let message = String::from_utf8(output.stderr).unwrap();
    // The refusal and its reason name no internal build or feature name.
    assert!(
        message.contains("This feature is not available in this build"),
        "{message}"
    );
    assert!(message.contains("此建置不提供這項功能"), "{message}");
    assert!(
        message.contains("reason=feature_not_in_this_release"),
        "{message}"
    );
    for internal in ["stall-zero", "stall_zero", "stall zero"] {
        assert!(!message.to_lowercase().contains(internal), "{message}");
    }
}

fn dispatch(id: &str) -> DispatchV1 {
    DispatchV1 {
        project: "p".into(),
        dispatch_id: id.into(),
        request_id: format!("request-{id}"),
        intent_digest: format!("intent-{id}"),
        requester: "human:requester".into(),
        target: "agent:worker".into(),
        task_id: None,
        message_id: None,
        run_id: Some(format!("run-{id}")),
        model: Some("model".into()),
        effort: Some("high".into()),
        parent_id: None,
        origin: DispatchOrigin::AskRun,
        grant_requirement: None,
        created_at: 100,
        admit_by: 200,
        generation: 1,
        phase: DispatchPhase::Reserved,
    }
}

fn timeout() -> TurnEndEvidenceV1 {
    TurnEndEvidenceV1 {
        agent: None,
        turn_id: None,
        ended_at: 150,
        observed_at: 150,
        class: EndClass::TimedOut,
        reason: "timeout_tool".into(),
        need: None,
        cleanup: None,
        reply_ref: None,
        result_ref: None,
        turn_outcome: None,
    }
}

#[test]
fn stall_zero_shared_sqlite_fences_settlement_and_rolls_back_side_effects() {
    let root = tempfile::tempdir().unwrap();
    let options = FileStoreOptions {
        dir: root.path().join("projects").join("p"),
        lock_timeout: Duration::from_secs(2),
        max_cache_bytes: 0,
    };
    let store = open_file_store(options.clone());
    let ledger = DispatchLedger::new(&store, "p");
    let first = dispatch("a");
    let queued = insert("messages", "queued", &"fixture").unwrap();
    assert_eq!(
        ledger.reserve(first.clone(), vec![queued.clone()]).unwrap(),
        first
    );
    let mut replay = first.clone();
    replay.dispatch_id = "different".into();
    assert_eq!(ledger.reserve(replay.clone(), vec![]).unwrap(), first);
    replay.intent_digest = "different-intent".into();
    assert_eq!(
        ledger.reserve(replay, vec![]).unwrap_err().code,
        ErrorCode::Conflict
    );
    assert!(store.get("messages", "queued").unwrap().is_some());
    assert!(
        ledger
            .lookup("human:other", &DispatchSelector::Dispatch("a".into()))
            .unwrap()
            .is_none()
    );

    ledger
        .compare_and_swap(
            "a",
            1,
            &mut |snapshot| {
                snapshot.dispatch.phase = DispatchPhase::Running;
                snapshot.started_at = Some(101);
                snapshot.dispatch.generation = 2;
                Ok(())
            },
            vec![],
        )
        .unwrap();
    let progress = ProgressV1 {
        dispatch_id: "a".into(),
        generation: 2,
        source_seq: 1,
        observed_at: 120,
        kind: ProgressKind::AssistantOutput,
        activity_id: None,
    };
    assert!(ledger.record_progress(progress.clone()).unwrap());
    assert!(!ledger.record_progress(progress).unwrap());
    assert_eq!(
        ledger.stage_timeout("a", 1, timeout()).unwrap_err().code,
        ErrorCode::StaleEpoch
    );
    ledger.stage_timeout("a", 2, timeout()).unwrap();
    let mut late = timeout();
    late.class = EndClass::Done;
    late.reply_ref = Some("late".into());
    assert_eq!(
        ledger
            .finish("a", 2, late, FinishChanges::default())
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );

    let output = insert("settled-replies", "uncommitted", &"fixture").unwrap();
    let error = ledger
        .finish(
            "a",
            2,
            timeout(),
            FinishChanges {
                writes: vec![output, queued],
                ..FinishChanges::default()
            },
        )
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert!(
        store
            .get("settled-replies", "uncommitted")
            .unwrap()
            .is_none()
    );
    assert!(ledger.end("a").unwrap().is_none());
    assert_eq!(ledger.event_head().unwrap(), 0);

    let reopened = open_file_store(options);
    let ledger = DispatchLedger::new(&reopened, "p");
    let end = ledger
        .finish("a", 2, timeout(), FinishChanges::default())
        .unwrap();
    assert_eq!(end.evidence.cleanup, Some(CleanupV1::CleanupUnconfirmed));
    assert_eq!(end.evidence.reason, "timeout_tool");
    assert_eq!(end.project_seq, 1);
    assert_eq!(
        ledger
            .finish("a", 2, timeout(), FinishChanges::default())
            .unwrap(),
        end
    );
    ledger.reserve(dispatch("b"), vec![]).unwrap();
    let second = ledger
        .finish("b", 1, timeout(), FinishChanges::default())
        .unwrap();
    assert_eq!(second.evidence.ended_at, end.evidence.ended_at);
    assert_eq!(second.project_seq, 2);
    assert!(
        ledger
            .read_events(0, 2, "human:other", false)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        ledger
            .read_events(0, 1, "human:requester", false)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        ledger
            .read_events(0, 2, "human:requester", false)
            .unwrap()
            .len(),
        2
    );
    assert!(reopened.prune(EVENTS, &|_| true, false).unwrap().is_empty());
    assert_eq!(
        ledger
            .read_events(0, 2, "human:requester", false)
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn stall_zero_shared_policy_separates_clamps_and_write_validation() {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    use wefton_policy_rules::policy_limits::{stall_zero_policy, validate_stall_zero_limits};
    let limits = JsonValue::Object(
        [(
            "timeouts".into(),
            JsonValue::Object(
                [
                    (
                        "firstEventMs".into(),
                        JsonValue::Number(JsonNumber::Unsigned(360_000)),
                    ),
                    (
                        "toolMaxMs".into(),
                        JsonValue::Number(JsonNumber::Unsigned(30_000)),
                    ),
                ]
                .into(),
            ),
        )]
        .into(),
    );
    assert!(validate_stall_zero_limits(&limits).is_err());
    let read = stall_zero_policy(&limits);
    assert_eq!(read.first_event_ms, 300_000);
    assert_eq!(read.tool_ms, 30_000);
    assert_eq!(read.idle_ms, 600_000);
    assert_eq!(read.total_ms, 21_600_000);
    assert_eq!(read.stall_minutes, 30);
    assert_eq!(read.consumption_reminder_minutes, 15);
    assert_eq!(read.warnings.len(), 1);
}

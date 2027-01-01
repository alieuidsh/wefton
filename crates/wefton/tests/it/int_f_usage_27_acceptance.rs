//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use crate::harness::snapshot_dir::*;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue};

const PROJECT: &str = "project_7123456789abcdef0123456789abcdef";
const ACTOR: &str = "human:review";

fn service_setup(tag: &str) -> (tempfile::TempDir, GlobalContext) {
    let dir = tempfile::Builder::new()
        .prefix("INT-F-USAGE-27 測試 ")
        .tempdir()
        .expect("acceptance temp dir");
    println!("INT-F-USAGE-27 {tag} data_dir={}", dir.path().display());
    std::fs::write(dir.path().join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    let context = GlobalContext {
        data_dir: dir.path().to_path_buf(),
        data_source: "int-f-usage-27".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let factories = wefton::n01_service_factories();
    let set = wefton_cli::compose::compose(&factories, &context, None).unwrap_or_else(|failure| {
        panic!(
            "production compose failed: {} ({:?})",
            failure.cause.message, failure.cause.code
        )
    });
    wefton::n01_commands::imp::ensure_bootstrap_directories(&set, None).unwrap_or_else(|error| {
        panic!(
            "production data-dir layout failed: {} ({:?})",
            error.message, error.code
        )
    });
    let before = snapshot_dir(dir.path());
    assert!(
        !before.is_empty(),
        "real data directory must hold production files to compare"
    );
    drop(set);
    (dir, context)
}

fn seed_project(context: &GlobalContext) {
    use wefton_state_ports::store::InsertRecord;
    let factories = wefton::n01_service_factories();
    let set = match wefton_cli::compose::compose(&factories, context, None) {
        Ok(set) => set,
        Err(failure) => panic!(
            "production compose for seeding: {} ({:?})",
            failure.cause.message, failure.cause.code
        ),
    };
    let state = set
        .state_inputs()
        .expect("production state inputs")
        .state
        .clone();
    if state
        .store()
        .get("projects", PROJECT)
        .expect("seed read")
        .is_none()
    {
        let mut fields = std::collections::BTreeMap::new();
        fields.insert(
            "name".into(),
            JsonValue::String(format!("int-usage-27-{PROJECT}")),
        );
        fields.insert(
            "createdAt".into(),
            JsonValue::String("2026-01-01T00:00:00.000Z".into()),
        );
        // No background runner: a CLI child that queues work must not start
        // a detached runner that outlives the test's temp dir.
        fields.insert(
            "policy".into(),
            JsonValue::Object(
                [(
                    "limits".into(),
                    JsonValue::Object(
                        [(
                            "runner".into(),
                            JsonValue::Object(
                                [("auto_start".into(), JsonValue::Bool(false))].into(),
                            ),
                        )]
                        .into(),
                    ),
                )]
                .into(),
            ),
        );
        state
            .store()
            .insert(
                "projects",
                &InsertRecord {
                    id: PROJECT.into(),
                    fields,
                },
            )
            .expect("seed project insert");
    }
    wefton::n01_commands::imp::ensure_bootstrap_directories(&set, Some(PROJECT))
        .expect("project layout");
}

fn version_handler(
    _argv: &[String],
    _context: &GlobalContext,
    _out: &mut dyn std::io::Write,
) -> Result<wefton_cli::cli_output::ExitCode, wefton_foundation::core_error::WeftonError> {
    Ok(wefton_cli::cli_output::ExitCode::Success)
}

fn words(items: &[&str]) -> Vec<String> {
    items.iter().map(|word| word.to_string()).collect()
}

#[allow(dead_code)]
fn expect_reminder_metadata(error: &wefton_foundation::core_error::WeftonError) {
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(
            "usage_notice_line_not_in_first_release".into()
        ))
    );
    assert_eq!(
        error.details.get("message_zh_tw"),
        Some(&JsonValue::String("此版本不支援".into())),
        "the refusal retains its zh-TW detail: {error:?}"
    );
    assert!(
        error.message.contains("not supported in this release"),
        "the diagnostic is English: {error:?}"
    );
    assert!(
        error.message.contains("此版本不支援"),
        "the diagnostic is zh-TW: {error:?}"
    );
}

#[test]
fn int_f_usage_27_registry_diagnostic() {
    // Usage status is implemented; a seeded project with no
    // agents/configured pools prints the bilingual header and exits success.
    let (dir, context) = service_setup("registry");
    seed_project(&context);
    let argv = words(&["usage", "status", "--project", PROJECT, "--actor", ACTOR]);
    let handlers = wefton::n01_commands::handlers();
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let first = wefton_cli::compose::run_installed_command_with_handlers(
        &argv,
        context.clone(),
        version_handler,
        &handlers,
        &mut stdout,
        &mut stderr,
    );
    let exit = match first {
        Ok(exit) => exit,
        Err(failure) => panic!(
            "usage status must succeed, got {} ({:?})",
            failure.cause.message, failure.cause.code
        ),
    };
    assert_eq!(exit, wefton_cli::cli_output::ExitCode::Success);
    let text = String::from_utf8(stdout.clone()).expect("status output is UTF-8");
    assert!(text.contains("Usage status checked at"), "{text}");
    assert!(text.contains("用量狀態"), "{text}");
    assert!(text.contains("no configured pools"), "{text}");
    let (mut stdout2, mut stderr2) = (Vec::new(), Vec::new());
    let second = wefton_cli::compose::run_installed_command_with_handlers(
        &argv,
        context.clone(),
        version_handler,
        &handlers,
        &mut stdout2,
        &mut stderr2,
    );
    match &second {
        Ok(exit) => assert_eq!(*exit, wefton_cli::cli_output::ExitCode::Success),
        Err(failure) => panic!(
            "repeated usage status must succeed: {}",
            failure.cause.message
        ),
    }
    // The checked_at header carries the real clock; the pool lines are stable.
    let tail = |bytes: &[u8]| {
        let text = String::from_utf8_lossy(bytes);
        text.lines().skip(1).collect::<Vec<_>>().join("\n")
    };
    assert_eq!(
        tail(&stdout2),
        tail(&stdout),
        "repeated status pool lines are stable"
    );
    let _ = dir;
}

#[test]
fn int_f_usage_27_bare_empty_selection() {
    // Usage belongs to set-up runtimes: a project with no runtime set
    // up refuses with the cause and `wefton setup`, never success/0.
    let (dir, context) = service_setup("bare-empty");
    seed_project(&context);
    let before = snapshot_dir(dir.path());
    let argv = words(&["usage", "--project", PROJECT, "--actor", ACTOR, "--json"]);
    let handlers = wefton::n01_commands::handlers();
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let outcome = wefton_cli::compose::run_installed_command_with_handlers(
        &argv,
        context.clone(),
        version_handler,
        &handlers,
        &mut stdout,
        &mut stderr,
    );
    let failure = match outcome {
        Ok(code) => panic!(
            "usage with no runtime set up must refuse, got {code:?} with {}",
            String::from_utf8_lossy(&stdout)
        ),
        Err(failure) => failure,
    };
    assert_eq!(
        failure.cause.details.get("reason"),
        Some(&JsonValue::String("usage_no_runtime_setup".into())),
    );
    for needle in ["no runtime is set up", "`wefton setup`", "尚未設定"] {
        assert!(
            failure.cause.message.contains(needle),
            "{}",
            failure.cause.message
        );
    }
    assert!(!failure.cause.message.contains("wefton login"));
    assert!(stdout.is_empty(), "no successful empty output on refusal");
    assert_eq!(
        snapshot_dir(dir.path()),
        before,
        "refused query leaves the real data directory unchanged"
    );
}

#[test]
fn int_f_usage_27_empty_selection_at_terminal_keeps_the_vendor_open() {
    use wefton_foundation::next_command::quote;
    let (_dir, context) = service_setup("empty-terminal");
    seed_project(&context);
    let home = tempfile::tempdir().unwrap();
    let data = quote(context.data_dir.to_str().unwrap());
    let program = quote(env!("CARGO_BIN_EXE_wefton"));
    for (lang, query, cause, next) in [
        ("en", "usage", "no runtime is set up", "Next: "),
        (
            "zh-TW",
            "usage --runtime all",
            "尚未設定任何執行環境",
            "下一步：",
        ),
    ] {
        let line =
            format!("{program} {query} --project {PROJECT} --actor {ACTOR} --data-dir {data}");
        let mut command = wefton_testkit::command_from("/usr/bin/script");
        command
            .env_clear()
            .env("HOME", home.path())
            .env("PATH", "/usr/bin:/bin")
            .env("WEFTON_LANG", lang)
            .env("WEFTON_RUNNER_AUTO_START", "0")
            .args(["-qefc", &line, "/dev/null"]);
        let output = crate::harness::ext::run_command_timeout(
            &mut command,
            std::time::Duration::from_secs(20),
        )
        .unwrap();
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(!output.status.success() && text.contains(cause), "{text}");
        let commands: Vec<_> = text.lines().filter(|line| line.starts_with(next)).collect();
        assert_eq!(
            commands,
            [format!("{next}wefton setup --data-dir {data}")],
            "{text}"
        );
    }
}

#[test]
fn int_f_usage_27_bare_context_refusal() {
    let (dir, context) = service_setup("bare-context");
    let before = snapshot_dir(dir.path());
    let argv = words(&["usage", "--actor", ACTOR]);
    let handlers = wefton::n01_commands::handlers();
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let outcome = wefton_cli::compose::run_installed_command_with_handlers(
        &argv,
        context.clone(),
        version_handler,
        &handlers,
        &mut stdout,
        &mut stderr,
    );
    let failure = match outcome {
        Ok(code) => panic!(
            "context refusal must not succeed, got {code:?} with {}",
            String::from_utf8_lossy(&stdout)
        ),
        Err(failure) => failure,
    };
    assert_eq!(failure.cause.code, ErrorCode::InvalidInput);
    assert_eq!(
        failure.cause.details.get("reason"),
        Some(&JsonValue::String(
            "usage_project_context_unavailable".into()
        )),
        "bare usage without a project names the missing context"
    );
    assert!(stdout.is_empty(), "no successful empty output on refusal");
    assert_eq!(
        snapshot_dir(dir.path()),
        before,
        "refused query leaves the real data directory unchanged"
    );
}

const CODEX_RUNTIME: &str = "openai.codex";

fn seed_agent(context: &GlobalContext, agent_id: &str, runtime: &str) {
    use wefton_state_ports::store::InsertRecord;
    let factories = wefton::n01_service_factories();
    let set = match wefton_cli::compose::compose(&factories, context, None) {
        Ok(set) => set,
        Err(failure) => panic!(
            "production compose for seeding: {} ({:?})",
            failure.cause.message, failure.cause.code
        ),
    };
    let state = set
        .state_inputs()
        .expect("production state inputs")
        .state
        .clone();
    let mut selection = std::collections::BTreeMap::new();
    selection.insert("model".to_string(), JsonValue::String("route".into()));
    selection.insert("effort".to_string(), JsonValue::String("route".into()));
    state
        .project_store(PROJECT)
        .expect("project store")
        .insert(
            "agents",
            &InsertRecord {
                id: agent_id.into(),
                fields: std::collections::BTreeMap::from([
                    ("projectId".into(), JsonValue::String(PROJECT.into())),
                    ("name".into(), JsonValue::String(agent_id.into())),
                    ("role".into(), JsonValue::String("worker".into())),
                    ("runtimePluginId".into(), JsonValue::String(runtime.into())),
                    ("modelSelection".into(), JsonValue::Object(selection)),
                    ("status".into(), JsonValue::String("IDLE".into())),
                    (
                        "createdAt".into(),
                        JsonValue::String("2026-01-01T00:00:00.000Z".into()),
                    ),
                ]),
            },
        )
        .expect("seed agent");
}

fn seed_codex_agent(context: &GlobalContext) {
    seed_agent(context, "codex-1", CODEX_RUNTIME);
}

fn record_turn(
    context: &GlobalContext,
    agent_id: &str,
    runtime: &str,
    message_id: &str,
    at_secs: u64,
) {
    use std::time::{Duration, UNIX_EPOCH};
    let factories = wefton::n01_service_factories();
    let set = match wefton_cli::compose::compose(&factories, context, None) {
        Ok(set) => set,
        Err(failure) => panic!(
            "production compose for seeding: {} ({:?})",
            failure.cause.message, failure.cause.code
        ),
    };
    let state = set
        .state_inputs()
        .expect("production state inputs")
        .state
        .clone();
    let handles = set.handles();
    let ledger =
        wefton_usage::budget::budget_ledger(state.clone(), handles.clone(), handles.clone());
    let limits = wefton_usage::budget::budget_limits(&JsonValue::Object(Default::default()));
    let request = wefton_usage::budget::TurnReservationRequest {
        project_id: PROJECT.into(),
        runtime_plugin_id: runtime.into(),
        agent_id: agent_id.into(),
        message_id: message_id.into(),
        attempt: 1,
        now: UNIX_EPOCH + Duration::from_secs(at_secs),
    };
    let reservation =
        wefton_usage::budget::reserve_turn(&ledger, &request, &limits).expect("record turn");
    assert!(reservation.ok, "the ledger must admit the turn");
}

fn record_live_reading(context: &GlobalContext, runtime: &str) {
    // One successful quota read on the production read-state path for the
    // binding the report path itself will see, so this runtime counts as
    // "has a reading" while runtimes without one keep their own reason.
    use wefton_feature_ports::agents::AgentService;
    let factories = wefton::n01_service_factories();
    let set = match wefton_cli::compose::compose(&factories, context, None) {
        Ok(set) => set,
        Err(failure) => panic!(
            "production compose for seeding: {} ({:?})",
            failure.cause.message, failure.cause.code
        ),
    };
    let state = set
        .state_inputs()
        .expect("production state inputs")
        .state
        .clone();
    let handles = set.handles();
    let bindings = handles.bindings(PROJECT).expect("production bindings");
    let binding = bindings
        .iter()
        .find(|binding| binding.runtime_or_route_id == runtime)
        .unwrap_or_else(|| panic!("a binding for {runtime}: {bindings:?}"));
    let reads = wefton_usage::read_state::read_state(state.clone());
    let quota = wefton_contracts::usage_records::QuotaIdentity {
        project_id: PROJECT.into(),
        runtime_or_route_id: runtime.into(),
        opaque_source_id: binding.opaque_source_binding.clone(),
        pool: "pool".into(),
        window: "weekly".into(),
        model_scope: None,
    };
    let read = wefton_usage_rules::read_parse::NormalizedRead {
        windows: vec![wefton_usage_rules::read_parse::NormalizedWindow {
            quota,
            used_percent: Some(42.0),
            remaining_percent: Some(58.0),
            reset_at_utc: Some(
                std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_767_312_000),
            ),
            reset_semantics: wefton_contracts::usage_records::ResetSemantics::Unknown,
            basis: wefton_contracts::usage_records::MeasurementBasis::Measured,
        }],
        completeness: wefton_contracts::usage_records::ReadingCompleteness::Complete,
        missing: Vec::new(),
        reason: None,
        stage: None,
    };
    wefton_usage::read_state::record_read(&reads, binding, &read, std::time::SystemTime::now())
        .expect("record live reading");
}

const UNBOUND_RUNTIME: &str = "anthropic.claude";

fn seed_mixed_reasons(context: &GlobalContext) {
    // Agent codex-1 is bound to openai.codex and has a live quota reading, so
    // its turns carry runtime_did_not_report_tokens. The anthropic.claude turn
    // keeps its historical runtime with no agent binding left, so it carries
    // wefton_does_not_capture_tokens_yet. Timestamps order the receipts: the
    // unbound turn sorts first.
    seed_project(context);
    seed_agent(context, "codex-1", CODEX_RUNTIME);
    record_live_reading(context, CODEX_RUNTIME);
    record_turn(
        context,
        "codex-1",
        UNBOUND_RUNTIME,
        "usage-27-r2-m1",
        1_767_225_600,
    );
    record_turn(
        context,
        "codex-1",
        CODEX_RUNTIME,
        "usage-27-r2-m2",
        1_767_229_200,
    );
    record_turn(
        context,
        "codex-1",
        CODEX_RUNTIME,
        "usage-27-r2-m3",
        1_767_232_800,
    );
}

fn record_two_codex_turns(context: &GlobalContext) {
    use std::time::{Duration, UNIX_EPOCH};
    let factories = wefton::n01_service_factories();
    let set = match wefton_cli::compose::compose(&factories, context, None) {
        Ok(set) => set,
        Err(failure) => panic!(
            "production compose for seeding: {} ({:?})",
            failure.cause.message, failure.cause.code
        ),
    };
    let state = set
        .state_inputs()
        .expect("production state inputs")
        .state
        .clone();
    let handles = set.handles();
    let ledger =
        wefton_usage::budget::budget_ledger(state.clone(), handles.clone(), handles.clone());
    let limits = wefton_usage::budget::budget_limits(&JsonValue::Object(Default::default()));
    for message in ["usage-27-m1", "usage-27-m2"] {
        let request = wefton_usage::budget::TurnReservationRequest {
            project_id: PROJECT.into(),
            runtime_plugin_id: CODEX_RUNTIME.into(),
            agent_id: "codex-1".into(),
            message_id: message.into(),
            attempt: 1,
            now: UNIX_EPOCH + Duration::from_secs(1_767_225_600),
        };
        let reservation =
            wefton_usage::budget::reserve_turn(&ledger, &request, &limits).expect("record turn");
        assert!(reservation.ok, "the ledger must admit the turn");
    }
}

fn installed_report(
    argv: &[String],
    context: &GlobalContext,
) -> (
    Result<wefton_cli::cli_output::ExitCode, wefton_cli::compose::CompositionFailure>,
    Vec<u8>,
    Vec<u8>,
) {
    let handlers = wefton::n01_commands::handlers();
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let outcome = wefton_cli::compose::run_installed_command_with_handlers(
        argv,
        context.clone(),
        version_handler,
        &handlers,
        &mut stdout,
        &mut stderr,
    );
    (outcome, stdout, stderr)
}

fn expect_exit(
    outcome: &Result<wefton_cli::cli_output::ExitCode, wefton_cli::compose::CompositionFailure>,
    want: wefton_cli::cli_output::ExitCode,
    what: &str,
) {
    match outcome {
        Ok(got) if *got == want => {}
        Ok(got) => panic!(
            "{what}: want exit {}, got {}",
            wefton_cli::cli_output::exit_code(want),
            wefton_cli::cli_output::exit_code(got.clone()),
        ),
        Err(failure) => panic!(
            "{what}: want exit {}, got error {} ({:?})",
            wefton_cli::cli_output::exit_code(want),
            failure.cause.message,
            failure.cause.code,
        ),
    }
}

#[test]
fn int_f_usage_27_report_json_rows() {
    // USAGE-01 A: a fixture project with 2 recorded Codex turns prints
    // per-group rows with turns=2 and the N08 token fields/reasons.
    let (dir, context) = service_setup("report");
    seed_project(&context);
    seed_codex_agent(&context);
    record_two_codex_turns(&context);
    let warm = words(&[
        "usage",
        "report",
        "--project",
        PROJECT,
        "--actor",
        ACTOR,
        "--json",
    ]);
    let (warm_outcome, _, _) = installed_report(&warm, &context);
    assert!(
        warm_outcome.is_ok(),
        "the warm-up report settles one-time bootstrap artifacts",
    );
    let before = snapshot_dir(dir.path());
    let argv = words(&[
        "usage",
        "report",
        "--project",
        PROJECT,
        "--actor",
        ACTOR,
        "--json",
    ]);
    let (outcome, stdout, stderr) = installed_report(&argv, &context);
    expect_exit(
        &outcome,
        wefton_cli::cli_output::ExitCode::Success,
        "the JSON report must succeed",
    );
    assert!(
        stderr.is_empty(),
        "a successful report writes no diagnostics"
    );
    let value: serde_json::Value = serde_json::from_slice(&stdout).expect("report JSON");
    assert_eq!(value["incomplete"], true);
    assert_eq!(value["exit"], 0);
    let rows = value["rows"].as_array().expect("rows array");
    assert_eq!(rows.len(), 1, "one agent group: {value}");
    let row = &rows[0];
    assert_eq!(row["group"], "codex-1");
    assert_eq!(row["group_by"], "agent");
    assert_eq!(row["turns"], 2, "two recorded turns: {row}");
    for field in ["input_tokens", "output_tokens", "total_tokens"] {
        assert!(row[field].is_null(), "{field} stays null: {row}");
        assert_eq!(
            row[format!("{field}_reason")],
            "wefton_does_not_capture_tokens_yet",
            "{field} names what is missing: {row}"
        );
    }
    assert_eq!(
        snapshot_dir(dir.path()),
        before,
        "the report leaves the real data directory unchanged"
    );
}

#[test]
fn int_f_usage_27_report_text_bilingual() {
    // USAGE-01 B: with no token data the text output prints the per-field
    // reason in both languages alongside the incomplete state.
    let (dir, context) = service_setup("report-text");
    seed_project(&context);
    seed_codex_agent(&context);
    record_two_codex_turns(&context);
    let warm = words(&["usage", "report", "--project", PROJECT, "--actor", ACTOR]);
    let (warm_outcome, _, _) = installed_report(&warm, &context);
    assert!(warm_outcome.is_ok(), "the warm-up report must succeed");
    let before = snapshot_dir(dir.path());
    let argv = words(&["usage", "report", "--project", PROJECT, "--actor", ACTOR]);
    let (outcome, stdout, stderr) = installed_report(&argv, &context);
    expect_exit(
        &outcome,
        wefton_cli::cli_output::ExitCode::Success,
        "the text report must succeed",
    );
    assert!(
        stderr.is_empty(),
        "a successful report writes no diagnostics"
    );
    let text = String::from_utf8(stdout).expect("report text is UTF-8");
    assert!(!text.contains("cached_input_percent"), "{text}");
    assert!(!text.contains("快取輸入百分比"), "{text}");
    assert!(!text.contains("not told by the vendor"), "{text}");
    assert!(!text.contains("供應商未告知"), "{text}");
    assert!(text.contains("report agent=codex-1 turns=2"), "{text}");
    assert!(text.contains("報告 agent=codex-1 回合=2"), "{text}");
    assert!(
        text.contains("input_tokens=not known (reason: wefton_does_not_capture_tokens_yet)"),
        "{text}"
    );
    assert!(
        text.contains("輸入詞元=不知道（原因：wefton_does_not_capture_tokens_yet）"),
        "{text}"
    );
    assert!(
        text.contains("total_tokens=not known (reason: wefton_does_not_capture_tokens_yet)"),
        "{text}"
    );
    assert!(
        text.contains("總詞元=不知道（原因：wefton_does_not_capture_tokens_yet）"),
        "{text}"
    );
    assert!(
        text.contains("usage report incomplete, exit 0 (reason: usage_report_incomplete)"),
        "{text}"
    );
    assert!(
        text.contains("用量報告不完整，結束碼 0（原因：usage_report_incomplete）"),
        "{text}"
    );
    assert_eq!(
        snapshot_dir(dir.path()),
        before,
        "the text report leaves the real data directory unchanged"
    );
}

#[test]
fn int_f_usage_27_report_strict_and_complete() {
    // USAGE-01 C: --strict exits non-zero on the incomplete 2-turn report and
    // zero on a complete (turn-free) report; neither run writes the store.
    let (dir, context) = service_setup("report-strict");
    seed_project(&context);
    seed_codex_agent(&context);
    record_two_codex_turns(&context);
    let warm = words(&[
        "usage",
        "report",
        "--project",
        PROJECT,
        "--actor",
        ACTOR,
        "--strict",
    ]);
    let (warm_outcome, _, _) = installed_report(&warm, &context);
    assert!(
        warm_outcome.is_ok(),
        "the warm-up strict report settles bootstrap artifacts",
    );
    let before = snapshot_dir(dir.path());
    let argv = words(&[
        "usage",
        "report",
        "--project",
        PROJECT,
        "--actor",
        ACTOR,
        "--strict",
        "--json",
    ]);
    let (outcome, stdout, stderr) = installed_report(&argv, &context);
    expect_exit(
        &outcome,
        wefton_cli::cli_output::ExitCode::RuntimeFailure,
        "strict on an incomplete report exits 1",
    );
    assert!(stderr.is_empty(), "a strict report writes no diagnostics");
    let value: serde_json::Value = serde_json::from_slice(&stdout).expect("report JSON");
    assert_eq!(value["incomplete"], true);
    assert_eq!(
        value["exit"], 1,
        "strict maps incomplete to exit 1: {value}"
    );
    assert_eq!(
        snapshot_dir(dir.path()),
        before,
        "the strict report leaves the real data directory unchanged"
    );
    let (empty_dir, empty_context) = service_setup("report-complete");
    seed_project(&empty_context);
    let warm = words(&[
        "usage",
        "report",
        "--project",
        PROJECT,
        "--actor",
        ACTOR,
        "--strict",
        "--json",
    ]);
    let (warm_outcome, _, _) = installed_report(&warm, &empty_context);
    assert!(
        warm_outcome.is_ok(),
        "the warm-up complete report must succeed"
    );
    let empty_before = snapshot_dir(empty_dir.path());
    let (outcome, stdout, stderr) = installed_report(&warm, &empty_context);
    expect_exit(
        &outcome,
        wefton_cli::cli_output::ExitCode::Success,
        "strict on a complete report exits 0",
    );
    assert!(stderr.is_empty(), "a complete report writes no diagnostics");
    let value: serde_json::Value = serde_json::from_slice(&stdout).expect("report JSON");
    assert_eq!(value["incomplete"], false);
    assert_eq!(value["exit"], 0);
    assert_eq!(value["rows"], serde_json::json!([]));
    assert_eq!(
        snapshot_dir(empty_dir.path()),
        empty_before,
        "the complete report leaves the real data directory unchanged"
    );
}

#[test]
fn int_f_usage_27_report_json_diagnostics() {
    // --json carries the report diagnostics, so a
    // failed read is explained instead of returning an empty reason.
    let (dir, context) = service_setup("report-json-diag");
    seed_project(&context);
    seed_codex_agent(&context);
    record_two_codex_turns(&context);
    let warm = words(&[
        "usage",
        "report",
        "--project",
        PROJECT,
        "--actor",
        ACTOR,
        "--json",
    ]);
    let (warm_outcome, _, _) = installed_report(&warm, &context);
    assert!(warm_outcome.is_ok(), "the warm-up report must succeed");
    let before = snapshot_dir(dir.path());
    let (outcome, stdout, stderr) = installed_report(&warm, &context);
    expect_exit(
        &outcome,
        wefton_cli::cli_output::ExitCode::Success,
        "the JSON report must succeed",
    );
    assert!(stderr.is_empty(), "a report writes no stderr diagnostics");
    let value: serde_json::Value = serde_json::from_slice(&stdout).expect("report JSON");
    let diagnostics = value["diagnostics"]
        .as_array()
        .unwrap_or_else(|| panic!("--json carries diagnostics: {value}"));
    assert!(
        diagnostics
            .iter()
            .any(|diagnostic| diagnostic == "usage_read_failed runtime=openai.codex"),
        "the failed read is explained in JSON: {value}"
    );
    assert_eq!(
        snapshot_dir(dir.path()),
        before,
        "the report leaves the real data directory unchanged"
    );
    let (empty_dir, empty_context) = service_setup("report-json-diag-empty");
    seed_project(&empty_context);
    let (outcome, stdout, _) = installed_report(&warm, &empty_context);
    expect_exit(
        &outcome,
        wefton_cli::cli_output::ExitCode::Success,
        "the turn-free JSON report must succeed",
    );
    let value: serde_json::Value = serde_json::from_slice(&stdout).expect("report JSON");
    assert_eq!(
        value["diagnostics"],
        serde_json::json!([]),
        "a healthy report carries an empty diagnostics array: {value}"
    );
    let _ = empty_dir;
}

#[test]
fn int_f_usage_27_report_group_reasons_survive_pagination() {
    // Per-group token reasons come from the complete
    // groups, not the paginated details. --offset 1 drops the only
    // anthropic.claude receipt from the details page, but that group keeps
    // its own reason instead of inheriting the most common one.
    let (dir, context) = service_setup("report-page-reason");
    seed_mixed_reasons(&context);
    let warm = words(&[
        "usage",
        "report",
        "--project",
        PROJECT,
        "--actor",
        ACTOR,
        "--group-by",
        "runtime",
        "--offset",
        "1",
        "--limit",
        "100",
        "--json",
    ]);
    let (warm_outcome, _, _) = installed_report(&warm, &context);
    assert!(warm_outcome.is_ok(), "the warm-up report must succeed");
    let before = snapshot_dir(dir.path());
    let (outcome, stdout, stderr) = installed_report(&warm, &context);
    expect_exit(
        &outcome,
        wefton_cli::cli_output::ExitCode::Success,
        "the paged JSON report must succeed",
    );
    assert!(stderr.is_empty(), "a report writes no stderr diagnostics");
    let value: serde_json::Value = serde_json::from_slice(&stdout).expect("report JSON");
    let rows = value["rows"].as_array().expect("rows array");
    assert_eq!(rows.len(), 2, "both runtime groups print: {value}");
    let row_for = |group: &str| {
        rows.iter()
            .find(|row| row["group"] == group)
            .unwrap_or_else(|| panic!("a row for {group}: {value}"))
    };
    let unbound = row_for(UNBOUND_RUNTIME);
    assert_eq!(unbound["turns"], 1, "one unbound turn: {unbound}");
    assert_eq!(
        unbound["input_tokens_reason"], "wefton_does_not_capture_tokens_yet",
        "the paged-out group keeps its own reason: {unbound}"
    );
    let bound = row_for(CODEX_RUNTIME);
    assert_eq!(bound["turns"], 2, "two bound turns: {bound}");
    assert_eq!(
        bound["input_tokens_reason"], "runtime_did_not_report_tokens",
        "the runtime with a reading keeps its reason: {bound}"
    );
    assert_eq!(
        snapshot_dir(dir.path()),
        before,
        "the paged report leaves the real data directory unchanged"
    );
}

#[test]
fn int_f_usage_27_report_mixed_group_reason() {
    // A group whose members disagree on the token
    // reason renders the single mixed code, in JSON and in both languages.
    let (dir, context) = service_setup("report-mixed-reason");
    seed_mixed_reasons(&context);
    let json_argv = words(&[
        "usage",
        "report",
        "--project",
        PROJECT,
        "--actor",
        ACTOR,
        "--json",
    ]);
    let (warm_outcome, _, _) = installed_report(&json_argv, &context);
    assert!(warm_outcome.is_ok(), "the warm-up report must succeed");
    let before = snapshot_dir(dir.path());
    let (outcome, stdout, stderr) = installed_report(&json_argv, &context);
    expect_exit(
        &outcome,
        wefton_cli::cli_output::ExitCode::Success,
        "the JSON report must succeed",
    );
    assert!(stderr.is_empty(), "a report writes no stderr diagnostics");
    let value: serde_json::Value = serde_json::from_slice(&stdout).expect("report JSON");
    let rows = value["rows"].as_array().expect("rows array");
    assert_eq!(rows.len(), 1, "one agent group: {value}");
    let row = &rows[0];
    assert_eq!(row["group"], "codex-1");
    assert_eq!(row["turns"], 3, "three mixed turns: {row}");
    for field in ["input_tokens", "output_tokens", "total_tokens"] {
        assert!(row[field].is_null(), "{field} stays null: {row}");
        assert_eq!(
            row[format!("{field}_reason")],
            "usage_token_reasons_mixed",
            "{field} carries the single mixed code: {row}"
        );
    }
    let text_argv = words(&["usage", "report", "--project", PROJECT, "--actor", ACTOR]);
    let (outcome, stdout, stderr) = installed_report(&text_argv, &context);
    expect_exit(
        &outcome,
        wefton_cli::cli_output::ExitCode::Success,
        "the text report must succeed",
    );
    assert!(stderr.is_empty(), "a report writes no stderr diagnostics");
    let text = String::from_utf8(stdout).expect("report text is UTF-8");
    assert!(
        text.contains("report agent=codex-1 turns=3"),
        "the mixed group prints its turns: {text}"
    );
    assert_eq!(
        row["token_reasons"],
        serde_json::json!([
            "runtime_did_not_report_tokens",
            "wefton_does_not_capture_tokens_yet"
        ]),
        "the row names every distinct reason: {row}"
    );
    assert!(
        text.contains("input_tokens=not known (reasons: runtime_did_not_report_tokens, wefton_does_not_capture_tokens_yet)"),
        "the EN line names the distinct reasons: {text}"
    );
    assert!(
        text.contains("輸入詞元=不知道（原因：runtime_did_not_report_tokens, wefton_does_not_capture_tokens_yet）"),
        "the zh-TW line names the distinct reasons: {text}"
    );
    assert_eq!(
        snapshot_dir(dir.path()),
        before,
        "the mixed report leaves the real data directory unchanged"
    );
}

#[test]
fn int_f_usage_27_alerts_answer_non_strict() {
    let (dir, context) = service_setup("alerts");
    seed_project(&context);
    let before = snapshot_dir(dir.path());
    let argv = words(&["usage", "alerts", "--project", PROJECT, "--actor", ACTOR]);
    let handlers = wefton::n01_commands::handlers();
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let outcome = wefton_cli::compose::run_installed_command_with_handlers(
        &argv,
        context.clone(),
        version_handler,
        &handlers,
        &mut stdout,
        &mut stderr,
    );
    match outcome {
        Ok(exit) => assert_eq!(exit, wefton_cli::cli_output::ExitCode::Success),
        Err(failure) => panic!(
            "alerts answer: {} ({:?})",
            failure.cause.message, failure.cause.code
        ),
    }
    assert!(stderr.is_empty(), "alerts write no stderr diagnostics");
    let text = String::from_utf8(stdout).expect("alerts text is UTF-8");
    assert!(
        text.contains("no usage alerts / 沒有用量警示"),
        "empty holds print the bilingual empty line: {text}"
    );
    assert!(
        text.contains("usage alerts exit 0"),
        "alerts print the exit trailer: {text}"
    );
    assert_eq!(
        snapshot_dir(dir.path()),
        before,
        "answered alerts leave the real data directory unchanged"
    );
}

#[test]
fn int_f_usage_27_alerts_answer_strict() {
    let (dir, context) = service_setup("alerts-strict");
    seed_project(&context);
    let before = snapshot_dir(dir.path());
    let argv = words(&[
        "usage",
        "alerts",
        "--project",
        PROJECT,
        "--actor",
        ACTOR,
        "--strict",
    ]);
    let handlers = wefton::n01_commands::handlers();
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let outcome = wefton_cli::compose::run_installed_command_with_handlers(
        &argv,
        context.clone(),
        version_handler,
        &handlers,
        &mut stdout,
        &mut stderr,
    );
    match outcome {
        Ok(exit) => assert_eq!(exit, wefton_cli::cli_output::ExitCode::Success),
        Err(failure) => panic!(
            "strict alerts answer: {} ({:?})",
            failure.cause.message, failure.cause.code
        ),
    }
    assert!(
        stderr.is_empty(),
        "strict alerts write no stderr diagnostics"
    );
    let text = String::from_utf8(stdout).expect("alerts text is UTF-8");
    assert!(
        text.contains("no usage alerts / 沒有用量警示"),
        "empty holds print the bilingual empty line: {text}"
    );
    assert_eq!(
        snapshot_dir(dir.path()),
        before,
        "answered strict alerts leave the real data directory unchanged"
    );
}

#[test]
fn int_f_usage_27_report_from_overflow() {
    let (dir, context) = service_setup("report-overflow");
    seed_project(&context);
    let before = snapshot_dir(dir.path());
    let argv = words(&[
        "usage",
        "report",
        "--project",
        PROJECT,
        "--actor",
        ACTOR,
        "--from",
        "18446744073709551615",
    ]);
    let handlers = wefton::n01_commands::handlers();
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let outcome = wefton_cli::compose::run_installed_command_with_handlers(
        &argv,
        context.clone(),
        version_handler,
        &handlers,
        &mut stdout,
        &mut stderr,
    );
    match outcome {
        Ok(wefton_cli::cli_output::ExitCode::UsageError) => {}
        Ok(other) => panic!(
            "out-of-range --from must be a usage error, got exit {}",
            wefton_cli::cli_output::exit_code(other.clone())
        ),
        Err(failure) => panic!(
            "out-of-range --from must be a usage error, got error {} ({:?})",
            failure.cause.message, failure.cause.code
        ),
    }
    assert!(stdout.is_empty(), "malformed input prints no report output");
    let stderr_text = String::from_utf8_lossy(&stderr);
    assert!(
        stderr_text.contains("representable time range"),
        "overflow is a bilingual usage error, got: {stderr_text}"
    );
    assert_eq!(
        snapshot_dir(dir.path()),
        before,
        "rejected input leaves the real data directory unchanged"
    );
}

// Seeding helper: one call per turn reads better than a struct here.
#[allow(clippy::too_many_arguments)]
fn record_split_turn(
    context: &GlobalContext,
    turn: &str,
    message_id: &str,
    agent_id: &str,
    runtime: &str,
    input: u64,
    output: u64,
    cache_read: Option<u64>,
    cache_write: Option<u64>,
    total: Option<u64>,
    estimated_turn: bool,
    providers: &[(&str, &str, u64, u64, u64, bool)],
) {
    use wefton_foundation::core_error::JsonNumber;
    use wefton_state_ports::store::InsertRecord;
    record_turn(context, agent_id, runtime, message_id, 1_767_225_600);
    let factories = wefton::n01_service_factories();
    let set = match wefton_cli::compose::compose(&factories, context, None) {
        Ok(set) => set,
        Err(failure) => panic!(
            "production compose for seeding: {} ({:?})",
            failure.cause.message, failure.cause.code
        ),
    };
    let state = set
        .state_inputs()
        .expect("production state inputs")
        .state
        .clone();
    let unsigned = |seen: u64| JsonValue::Number(JsonNumber::Unsigned(seen));
    let entries = JsonValue::Array(
        providers
            .iter()
            .map(|(provider, model, requests, input, output, estimated)| {
                let mut fields = vec![
                    (
                        "provider".to_string(),
                        JsonValue::String(provider.to_string()),
                    ),
                    ("model".to_string(), JsonValue::String(model.to_string())),
                    ("requests".to_string(), unsigned(*requests)),
                    ("tokensIn".to_string(), unsigned(*input)),
                    ("tokensOut".to_string(), unsigned(*output)),
                ];
                if *estimated {
                    fields.push(("estimated".to_string(), JsonValue::Bool(true)));
                }
                JsonValue::Object(fields.into_iter().collect())
            })
            .collect(),
    );
    let mut row_fields: std::collections::BTreeMap<String, JsonValue> =
        std::collections::BTreeMap::from([
            ("projectId".into(), JsonValue::String(PROJECT.into())),
            ("kind".into(), JsonValue::String("native-rpc".into())),
            ("action".into(), JsonValue::String("send_turn".into())),
            ("turnId".into(), JsonValue::String(turn.into())),
            ("agentId".into(), JsonValue::String(agent_id.into())),
            ("runtimeId".into(), JsonValue::String(runtime.into())),
            ("runId".into(), JsonValue::String("run-provider".into())),
            (
                "requestMessageIds".into(),
                JsonValue::Array(vec![JsonValue::String(message_id.into())]),
            ),
            ("tokensIn".into(), unsigned(input)),
            ("tokensOut".into(), unsigned(output)),
            ("tokensModel".into(), JsonValue::String("mix".into())),
            ("tokensProviders".into(), entries),
        ]);
    for (name, seen) in [
        ("tokensCacheRead", cache_read),
        ("tokensCacheWrite", cache_write),
        ("tokensTotal", total),
    ] {
        if let Some(seen) = seen {
            row_fields.insert(name.into(), unsigned(seen));
        }
    }
    if estimated_turn {
        row_fields.insert("tokensEstimated".into(), JsonValue::Bool(true));
    }
    state
        .project_store(PROJECT)
        .expect("project store")
        .insert(
            "host-run-records",
            &InsertRecord {
                id: format!("run:provider:{turn}"),
                fields: row_fields,
            },
        )
        .expect("seed split turn");
}

#[test]
fn usage_report_groups_turns_by_serving_provider() {
    let (_dir, context) = service_setup("provider-groups");
    seed_project(&context);
    seed_agent(&context, "codex-1", CODEX_RUNTIME);
    // Two turns: one split over two providers, one served by one.
    record_split_turn(
        &context,
        "turn-1",
        "usage-27-p1",
        "codex-1",
        CODEX_RUNTIME,
        11,
        5,
        None,
        None,
        None,
        false,
        &[("a", "m", 3, 10, 4, false), ("b", "m", 1, 1, 1, false)],
    );
    record_split_turn(
        &context,
        "turn-2",
        "usage-27-p2",
        "codex-1",
        CODEX_RUNTIME,
        4,
        2,
        None,
        None,
        None,
        false,
        &[("b", "m", 2, 4, 2, false)],
    );
    let argv = words(&[
        "usage",
        "report",
        "--project",
        PROJECT,
        "--actor",
        ACTOR,
        "--group-by",
        "provider",
        "--json",
    ]);
    let (outcome, stdout, stderr) = installed_report(&argv, &context);
    expect_exit(
        &outcome,
        wefton_cli::cli_output::ExitCode::Success,
        "the provider report must succeed",
    );
    assert!(
        stderr.is_empty(),
        "a successful report writes no diagnostics"
    );
    let value: serde_json::Value = serde_json::from_slice(&stdout).expect("report JSON");
    let rows = value["rows"].as_array().expect("rows array");
    assert_eq!(rows.len(), 2, "one group per provider: {value}");
    assert_eq!(rows[0]["group"], "a");
    assert_eq!(rows[0]["group_by"], "provider");
    assert_eq!(rows[0]["input_tokens"], 10);
    assert_eq!(rows[0]["output_tokens"], 4);
    assert_eq!(rows[0]["requests"], 3);
    assert_eq!(rows[1]["group"], "b");
    assert_eq!(rows[1]["input_tokens"], 5);
    assert_eq!(rows[1]["requests"], 3);
    // Every other grouping still sums each turn once.
    let argv = words(&[
        "usage",
        "report",
        "--project",
        PROJECT,
        "--actor",
        ACTOR,
        "--group-by",
        "agent",
        "--json",
    ]);
    let (outcome, stdout, _) = installed_report(&argv, &context);
    expect_exit(
        &outcome,
        wefton_cli::cli_output::ExitCode::Success,
        "the agent report must succeed",
    );
    let value: serde_json::Value = serde_json::from_slice(&stdout).expect("report JSON");
    let rows = value["rows"].as_array().expect("rows array");
    assert_eq!(rows.len(), 1, "one agent group: {value}");
    assert_eq!(rows[0]["input_tokens"], 15);
    assert_eq!(rows[0]["output_tokens"], 7);
    assert_eq!(rows[0]["requests"], 6);
}

fn report_rows(
    context: &GlobalContext,
    group_by: &str,
) -> (serde_json::Value, Vec<serde_json::Value>) {
    let argv = words(&[
        "usage",
        "report",
        "--project",
        PROJECT,
        "--actor",
        ACTOR,
        "--group-by",
        group_by,
        "--json",
    ]);
    let (outcome, stdout, stderr) = installed_report(&argv, context);
    expect_exit(
        &outcome,
        wefton_cli::cli_output::ExitCode::Success,
        "the report must succeed",
    );
    assert!(
        stderr.is_empty(),
        "a successful report writes no diagnostics"
    );
    let value: serde_json::Value = serde_json::from_slice(&stdout).expect("report JSON");
    let rows = value["rows"].as_array().expect("rows array").clone();
    (value, rows)
}

fn binary_report_rows(context: &GlobalContext, group: &str) -> Vec<serde_json::Value> {
    use std::time::Duration;
    use wefton_process::bounded::{BoundedCleanup, BoundedSpec, BoundedStdin, run_bounded};
    let mut args = words(&[
        "usage",
        "report",
        "--project",
        PROJECT,
        "--actor",
        ACTOR,
        "--group-by",
        group,
        "--json",
        "--data-dir",
    ]);
    args.push(context.data_dir.to_string_lossy().into_owned());
    let result = run_bounded(BoundedSpec {
        program: env!("CARGO_BIN_EXE_wefton").into(),
        args,
        env: [
            ("PATH".into(), "/usr/bin:/bin".into()),
            (
                "HOME".into(),
                context.data_dir.to_string_lossy().into_owned(),
            ),
        ]
        .into(),
        cwd: context.data_dir.clone(),
        stdin: BoundedStdin::Null,
        timeout: Duration::from_secs(30),
        cleanup: Duration::from_secs(5),
        max_output: 65536,
        stdout_cap: 65536,
        stderr_cap: 65536,
        appcontainer_sid: None,
    });
    assert!(
        !result.timed_out
            && result.cleanup == BoundedCleanup::VerifiedDead
            && result.exit.as_ref().is_some_and(|exit| exit.success()),
        "{result:?}"
    );
    let report: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    report["rows"].as_array().expect("report rows").clone()
}

/// A routed turn that runs over local midnight, on a host that ended before it
/// could record it: the report by day shows for each local day what the route's
/// account of that day shows.
#[test]
fn usage_report_by_day_agrees_with_the_routes_accounts() {
    use wefton_foundation::local_time::{day_text, install, local_day, next_local_day};
    use wefton_usage::api_route::{self, Book, Reserve, Runner, Used};
    install(|_| Some(8 * 3_600));
    let (_dir, context) = service_setup("route-days");
    seed_project(&context);
    seed_agent(&context, "pi-1", api_route::RUNTIME);
    // Five minutes to midnight and five past it, in UTC+8.
    let midnight = next_local_day(1_767_225_600);
    let (late, early) = (midnight - 300, midnight + 300);
    record_turn(&context, "pi-1", api_route::RUNTIME, "msg-1", late);
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: context.data_dir.clone(),
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 1024 * 1024,
        });
    let book = Book {
        id: "t".into(),
        route: "mix".into(),
        runner: Runner {
            pid: 1,
            started: "gone".into(),
        },
        fixed: None,
    };
    api_route::name_turn(
        &store,
        &book,
        PROJECT,
        "pi-1",
        "turn-1",
        &["msg-1".into()],
        late,
    )
    .unwrap();
    let ask = |attempt, now| {
        let ask = Reserve {
            attempt,
            provider: "a",
            model: "m",
            input: 10,
            want: 100,
            taken: 0,
            free: false,
        };
        api_route::reserve(&store, &book, &ask, now)
            .unwrap()
            .unwrap();
    };
    let used = Used {
        counted: 30,
        requests: 1,
        input: 10,
        output: 20,
        cache_read: Some(7),
        reported: true,
        ..Used::default()
    };
    ask(1, late);
    // One that begins before midnight and ends after it stays on its day.
    ask(2, late);
    ask(3, early);
    api_route::settle(&store, "t", 1, &used).unwrap();
    api_route::settle(&store, "t", 2, &used).unwrap();
    // The third was on its way when the host ended.
    api_route::settle_dead(&store, &|_| false, early).unwrap();
    let (value, rows) = report_rows(&context, "day");
    assert_eq!(rows.len(), 2, "{value}");
    for (now, counted) in [(late, 60), (early, 100)] {
        let account = api_route::day_use(&store, "mix", now).unwrap();
        assert_eq!(account.used, counted);
        let day = day_text(local_day(now));
        let row = rows.iter().find(|row| row["group"] == day.as_str());
        let row = row.unwrap_or_else(|| panic!("no {day}: {value}"));
        let shown = |name: &str| row[name].as_u64().unwrap_or(0);
        assert_eq!(shown("input_tokens") + shown("output_tokens"), account.used);
        assert_eq!(shown("cache_read_tokens"), account.cached);
    }
}

#[test]
fn usage_report_route_retry_keeps_the_interrupted_turn_and_prefers_the_host_end() {
    use std::time::{Duration, UNIX_EPOCH};
    use wefton_usage::{api_route, budget};

    let (_dir, context) = service_setup("route-retry");
    seed_project(&context);
    seed_agent(&context, "a1", PI_RUNTIME);
    seed_setup_runtimes(&context, &[PI_RUNTIME]);
    seed_api_route(&context, "mix", "m");
    let usage = crate::harness::ext::run_wefton(
        &context.data_dir,
        &["usage", "--project", PROJECT, "--actor", ACTOR, "--json"],
    );
    assert!(usage.status.success(), "{}", usage.stderr_str());
    let summary: serde_json::Value = serde_json::from_slice(&usage.stdout).unwrap();
    assert_eq!(summary["runtimes"][0]["windows"][0]["pool"], "mix");

    // The one surviving host end belongs to the retry, not the first reservation.
    record_split_turn(
        &context,
        "retry",
        "m1",
        "a1",
        PI_RUNTIME,
        20,
        3,
        None,
        None,
        Some(23),
        false,
        &[],
    );
    let set = wefton_cli::compose::compose(&wefton::n01_service_factories(), &context, None)
        .unwrap_or_else(|err| panic!("{}", err.cause.message));
    let state = &set.state_inputs().unwrap().state;
    let store = state.project_store(PROJECT).unwrap();
    let bind = |attempt, turn: &str| {
        let work = wefton_contracts::platform_tree_records::WorkIdentity {
            interface_revision: "v1".into(),
            schema_version: 1,
            request_id: "request".into(),
            scope: wefton_contracts::platform_records::PlatformScope {
                os: "linux".into(),
                user_identity: "user".into(),
                data_dir_identity: "data".into(),
                project_id: Some(PROJECT.into()),
            },
            reason_code: "work".into(),
            project_id: PROJECT.into(),
            agent_id: "a1".into(),
            run_id: "run-provider".into(),
            session_id: "session".into(),
            turn_id: Some(turn.into()),
            attempt_id: format!("work-{attempt}"),
            request_message_ids: vec!["m1".into()],
            task_ids: Vec::new(),
            runtime_id: PI_RUNTIME.into(),
            mode: "agent".into(),
            context_identity_ref: "context".into(),
            owner_epoch: 1,
            checkpoint_ref: None,
            stop_intent_revision: 0,
            predecessor_attempt_id: None,
        };
        let entry = budget::AttemptEntry {
            key: budget::AttemptKey {
                project: PROJECT.into(),
                runtime: PI_RUNTIME.into(),
                agent: "a1".into(),
                message: "m1".into(),
                attempt,
            },
            work,
            state: budget::AttemptState::New,
            reconciled: false,
            epoch: 1,
            window_end: None,
        };
        let guard = budget::ProjectBindingGuard::acquire(state.store(), store, PROJECT).unwrap();
        budget::write_binding_locked(
            &guard,
            &budget::OwnerEvidence {
                entry,
                reconciliation: false,
            },
            &mut budget::FullNotice {
                actor: ACTOR,
                after_seq: 0,
                held: &wefton_foundation::redact::held_value_registry(),
                relay: &mut || Ok(()),
            },
        )
        .unwrap();
        guard.release().unwrap();
    };
    bind(1, "interrupted");
    let report = || selection_report(&context, &[], false);
    assert_eq!(report()["attempts"]["unknown"], 1);

    let ledger = budget::budget_ledger(state.clone(), set.handles(), set.handles());
    let now = 1_767_225_660;
    let retry = budget::reserve_turn(
        &ledger,
        &budget::TurnReservationRequest {
            project_id: PROJECT.into(),
            runtime_plugin_id: PI_RUNTIME.into(),
            agent_id: "a1".into(),
            message_id: "m1".into(),
            attempt: 2,
            now: UNIX_EPOCH + Duration::from_secs(now),
        },
        &budget::budget_limits(&JsonValue::Object(Default::default())),
    )
    .unwrap()
    .reservation_id
    .unwrap();
    assert_eq!(report()["attempts"]["unknown"], 2);
    bind(2, "retry");
    let one = report();
    assert_eq!(one["attempts"]["unknown"], 1, "{one}");
    assert_eq!(one["details"][1]["attempt"], retry);
    assert_eq!(one["details"][1]["total_tokens"], 23);

    // Both relay copies survive a crash before cleanup. Only the interrupted
    // turn needs its estimate. The retry already has a durable measurement.
    for (turn, want) in [("interrupted", 100), ("retry", 200)] {
        let book = api_route::Book {
            id: format!("book-{turn}"),
            route: "mix".into(),
            runner: api_route::Runner {
                pid: std::process::id(),
                started: "gone".into(),
            },
            fixed: None,
        };
        api_route::name_turn(
            state.store(),
            &book,
            PROJECT,
            "a1",
            turn,
            &["m1".into()],
            now,
        )
        .unwrap();
        let ask = api_route::Reserve {
            attempt: 1,
            provider: "mix",
            model: "m",
            input: 10,
            want,
            taken: 0,
            free: false,
        };
        api_route::reserve(state.store(), &book, &ask, now)
            .unwrap()
            .unwrap();
    }
    api_route::settle_dead(state.store(), &|_| false, now).unwrap();
    let both = report();
    assert_eq!(both["attempts"]["total"], 2, "{both}");
    assert_eq!(both["details"][0]["total_tokens"], 100);
    assert_eq!(both["details"][0]["estimated"], true);
    assert_eq!(both["details"][1]["total_tokens"], 23);
    assert_eq!(both["rows"][0]["total_tokens"], 123);
    api_route::recorded(state.store(), PROJECT, "a1", "retry").unwrap();
    assert_eq!(report()["details"], both["details"]);
    let selected = selection_report(&context, &["--run", "run-provider"], false);
    assert_eq!(selected["attempts"]["total"], 1);
    assert_eq!(selected["details"][0]["attempt"], retry);
    assert_eq!(selected["rows"][0]["total_tokens"], 23);
}

#[test]
fn usage_report_direct_pi_input_is_stable_across_dimensions_and_cache_gaps() {
    let (_dir, context) = service_setup("pi-cache-input");
    seed_project(&context);
    seed_agent(&context, "pi-1", PI_RUNTIME);
    for (turn, read, write, expected) in [
        ("pi-known", Some(25), Some(5), 100),
        ("pi-gap", None, None, 200),
    ] {
        record_split_turn(
            &context,
            turn,
            &format!("usage-{turn}"),
            "pi-1",
            PI_RUNTIME,
            100,
            10,
            read,
            write,
            read.map(|_| 140),
            false,
            &[],
        );
        for group in ["runtime", "project", "agent", "model"] {
            let rows = binary_report_rows(&context, group);
            assert_eq!(rows.len(), 1, "{group}: {rows:?}");
            assert_eq!(rows[0]["input_tokens"], expected, "{group}: {rows:?}");
            if read.is_some() {
                assert_eq!(rows[0]["cache_read_tokens"], 25);
                assert_eq!(rows[0]["cache_write_tokens"], 5);
            }
        }
    }
}

#[test]
fn usage_report_cached_percent_for_known_and_unknown_turns() {
    let (_dir, context) = service_setup("cache-percent");
    seed_project(&context);
    seed_agent(&context, "codex-1", CODEX_RUNTIME);
    record_split_turn(
        &context,
        "turn-cache-1",
        "usage-cache-1",
        "codex-1",
        CODEX_RUNTIME,
        100,
        10,
        Some(25),
        None,
        Some(110),
        false,
        &[],
    );
    for group in ["runtime", "project"] {
        let (value, rows) = report_rows(&context, group);
        assert_eq!(rows.len(), 1, "{value}");
        assert_eq!(rows[0]["input_tokens"], 100);
        assert_eq!(rows[0]["cache_read_tokens"], 25);
        assert!(rows[0].get("cached_input_percent").is_none());
        let rows = binary_report_rows(&context, group);
        assert_eq!(rows[0]["cache_read_tokens"], 25);
        assert!(rows[0].get("cached_input_percent").is_none());
    }
    record_split_turn(
        &context,
        "turn-cache-2",
        "usage-cache-2",
        "codex-1",
        CODEX_RUNTIME,
        10,
        2,
        None,
        None,
        Some(12),
        false,
        &[],
    );
    for group in ["runtime", "project"] {
        let (value, rows) = report_rows(&context, group);
        assert_eq!(rows.len(), 1, "{value}");
        assert!(
            rows[0].get("cached_input_percent").is_none(),
            "unknown cache cannot become zero: {value}"
        );
        let rows = binary_report_rows(&context, group);
        assert!(rows[0].get("cached_input_percent").is_none());
    }
}

#[test]
fn usage_report_zero_cache_for_ambiguous_vendors() {
    for runtime in ["xai.grok", "meta.muse", "github.copilot", "google.agy"] {
        let (_dir, context) = service_setup("cache-zero-vendor");
        seed_project(&context);
        seed_agent(&context, "vendor-1", runtime);
        record_split_turn(
            &context,
            "turn-zero",
            "usage-zero",
            "vendor-1",
            runtime,
            100,
            10,
            Some(0),
            None,
            Some(110),
            false,
            &[],
        );
        for group in ["runtime", "project"] {
            let rows = binary_report_rows(&context, group);
            assert!(
                rows[0].get("cached_input_percent").is_none(),
                "{runtime} {group}"
            );
        }
    }
}

#[test]
fn usage_report_cached_percent_for_complete_provider_split() {
    let (_dir, context) = service_setup("cache-provider-percent");
    seed_project(&context);
    seed_agent(&context, "codex-1", CODEX_RUNTIME);
    record_split_turn(
        &context,
        "turn-cache-split",
        "usage-cache-split",
        "codex-1",
        CODEX_RUNTIME,
        30,
        2,
        Some(9),
        Some(1),
        Some(42),
        false,
        &[("a", "m", 1, 10, 1, false), ("b", "m", 1, 20, 1, false)],
    );
    let factories = wefton::n01_service_factories();
    let set = match wefton_cli::compose::compose(&factories, &context, None) {
        Ok(set) => set,
        Err(failure) => panic!("compose: {}", failure.cause.message),
    };
    let state = set.state_inputs().expect("state").state.clone();
    let store = state.project_store(PROJECT).expect("project store");
    store
        .update(
            "host-run-records",
            "run:provider:turn-cache-split",
            None,
            &mut |row| {
                let mut row = row.clone();
                let Some(JsonValue::Array(providers)) = row.fields.get_mut("tokensProviders")
                else {
                    panic!("providers")
                };
                for (entry, (read, write)) in providers.iter_mut().zip([(5, 1), (4, 0)]) {
                    let JsonValue::Object(fields) = entry else {
                        panic!("provider")
                    };
                    fields.insert(
                        "tokensCacheRead".into(),
                        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                            read,
                        )),
                    );
                    fields.insert(
                        "tokensCacheWrite".into(),
                        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                            write,
                        )),
                    );
                }
                Ok(Some(row))
            },
        )
        .expect("update provider counts");
    for group in ["runtime", "project"] {
        let (value, rows) = report_rows(&context, group);
        assert_eq!(rows.len(), 1, "{value}");
        assert_eq!(rows[0]["input_tokens"], 40, "{value}");
        assert_eq!(rows[0]["cache_read_tokens"], 9, "{value}");
        assert!(rows[0].get("cached_input_percent").is_none(), "{value}");
    }
}

#[test]
fn usage_report_multi_provider_turn_keeps_totals_and_counts_once() {
    let (_dir, context) = service_setup("provider-totals");
    seed_project(&context);
    seed_agent(&context, "codex-1", CODEX_RUNTIME);
    // One turn across two providers with turn-level cache and total.
    record_split_turn(
        &context,
        "turn-1",
        "usage-27-m1",
        "codex-1",
        CODEX_RUNTIME,
        15,
        10,
        Some(5),
        None,
        Some(25),
        false,
        &[
            ("openrouter", "m", 1, 10, 6, false),
            ("nim", "m", 1, 5, 4, false),
        ],
    );
    // By agent the turn sums once: no wipe, no double count.
    let (value, rows) = report_rows(&context, "agent");
    assert_eq!(rows.len(), 1, "one agent group: {value}");
    assert_eq!(rows[0]["turns"], 1);
    assert_eq!(rows[0]["input_tokens"], 15);
    assert_eq!(rows[0]["output_tokens"], 10);
    assert_eq!(rows[0]["total_tokens"], 25);
    assert_eq!(rows[0]["cache_read_tokens"], 5);
    assert_eq!(rows[0]["requests"], 2);
    assert_eq!(value["attempts"]["total"], 1);
    assert_eq!(value["attempts"]["observed"], 1);
    assert_eq!(value["attempts"]["unknown"], 0);
    // By provider each line shows what that provider reported; the
    // turn-level rest sits once under its own line.
    let (value, rows) = report_rows(&context, "provider");
    assert_eq!(rows.len(), 3, "two providers plus the turn rest: {value}");
    let row = |group: &str| {
        rows.iter()
            .find(|row| row["group"] == group)
            .unwrap_or_else(|| panic!("no {group} row: {value}"))
    };
    assert_eq!(row("openrouter")["input_tokens"], 10);
    assert_eq!(row("openrouter")["output_tokens"], 6);
    assert_eq!(row("openrouter")["requests"], 1);
    assert!(row("openrouter")["total_tokens"].is_null());
    assert_eq!(row("nim")["input_tokens"], 5);
    assert_eq!(row("nim")["output_tokens"], 4);
    assert_eq!(row("nim")["requests"], 1);
    assert!(row("nim")["total_tokens"].is_null());
    assert_eq!(row("unknown")["total_tokens"], 25);
    assert_eq!(row("unknown")["cache_read_tokens"], 5);
    assert!(row("unknown")["input_tokens"].is_null());
    let selected = selection_report(&context, &["--group-by", "model", "--model", "m"], false);
    assert_eq!(selected["attempts"]["total"], 1);
    assert_eq!(selected["rows"][0]["requests"], 2);
    assert_eq!(selected["rows"][0]["input_tokens"], 15);
    assert_eq!(selected["rows"][0]["total_tokens"], 25);
    assert_eq!(selected["rows"][0]["cache_read_tokens"], 5);
    assert_eq!(selected["rows"].as_array().unwrap().len(), 1);
}

#[test]
fn usage_report_groups_turns_by_model() {
    let (_dir, context) = service_setup("model-groups");
    seed_project(&context);
    seed_agent(&context, "codex-1", CODEX_RUNTIME);
    record_split_turn(
        &context,
        "turn-1",
        "usage-27-g1",
        "codex-1",
        CODEX_RUNTIME,
        10,
        4,
        None,
        None,
        None,
        false,
        &[("a", "model-a", 3, 10, 4, false)],
    );
    record_split_turn(
        &context,
        "turn-2",
        "usage-27-g2",
        "codex-1",
        CODEX_RUNTIME,
        4,
        2,
        None,
        None,
        None,
        false,
        &[("b", "model-b", 2, 4, 2, false)],
    );
    let (value, rows) = report_rows(&context, "model");
    assert_eq!(rows.len(), 2, "one group per model: {value}");
    assert_eq!(rows[0]["group"], "model-a");
    assert_eq!(rows[0]["input_tokens"], 10);
    assert_eq!(rows[0]["requests"], 3);
    assert_eq!(rows[1]["group"], "model-b");
    assert_eq!(rows[1]["input_tokens"], 4);
    assert_eq!(rows[1]["requests"], 2);
    let selected = selection_report(
        &context,
        &["--group-by", "model", "--model", "model-b"],
        false,
    );
    assert_eq!(selected["attempts"]["total"], 1);
    assert_eq!(selected["rows"], serde_json::json!([rows[1]]));
}

#[test]
fn usage_report_marks_estimated_amounts() {
    let (_dir, context) = service_setup("estimated-amounts");
    seed_project(&context);
    seed_agent(&context, "codex-1", CODEX_RUNTIME);
    // The nim entry never reported; its numbers are our own estimate.
    record_split_turn(
        &context,
        "turn-1",
        "usage-27-e1",
        "codex-1",
        CODEX_RUNTIME,
        15,
        10,
        None,
        None,
        Some(25),
        true,
        &[
            ("openrouter", "m", 1, 10, 6, false),
            ("nim", "m", 1, 5, 4, true),
        ],
    );
    let (value, rows) = report_rows(&context, "provider");
    let row = |group: &str| {
        rows.iter()
            .find(|row| row["group"] == group)
            .unwrap_or_else(|| panic!("no {group} row: {value}"))
    };
    assert_eq!(row("openrouter")["input_tokens"], 10);
    assert_eq!(row("openrouter")["input_tokens_estimated"], false);
    assert_eq!(row("nim")["input_tokens"], 5);
    assert_eq!(row("nim")["input_tokens_estimated"], true);
    // How often it was asked is counted, never estimated.
    assert_eq!(row("nim")["requests_estimated"], false);
    assert_eq!(row("unknown")["total_tokens"], 25);
    assert_eq!(row("unknown")["total_tokens_estimated"], true);
    let (_, rows) = report_rows(&context, "agent");
    assert_eq!(rows[0]["input_tokens"], 15);
    assert_eq!(rows[0]["input_tokens_estimated"], true);
    assert_eq!(rows[0]["total_tokens"], 25);
    assert_eq!(rows[0]["total_tokens_estimated"], true);
}

#[test]
fn usage_report_old_turn_without_providers_names_the_gap() {
    use wefton_state_ports::store::InsertRecord;
    let (_dir, context) = service_setup("old-turn");
    seed_project(&context);
    seed_agent(&context, "codex-1", CODEX_RUNTIME);
    record_turn(
        &context,
        "codex-1",
        CODEX_RUNTIME,
        "usage-27-o1",
        1_767_225_600,
    );
    let factories = wefton::n01_service_factories();
    let set = match wefton_cli::compose::compose(&factories, &context, None) {
        Ok(set) => set,
        Err(failure) => panic!(
            "production compose for seeding: {} ({:?})",
            failure.cause.message, failure.cause.code
        ),
    };
    let state = set
        .state_inputs()
        .expect("production state inputs")
        .state
        .clone();
    // A turn from before per-provider recording: counters, no providers.
    state
        .project_store(PROJECT)
        .expect("project store")
        .insert(
            "host-run-records",
            &InsertRecord {
                id: "run:old:turn-1".into(),
                fields: std::collections::BTreeMap::from([
                    ("projectId".into(), JsonValue::String(PROJECT.into())),
                    ("kind".into(), JsonValue::String("native-rpc".into())),
                    ("action".into(), JsonValue::String("send_turn".into())),
                    ("turnId".into(), JsonValue::String("turn-1".into())),
                    ("agentId".into(), JsonValue::String("codex-1".into())),
                    ("runtimeId".into(), JsonValue::String(CODEX_RUNTIME.into())),
                    ("runId".into(), JsonValue::String("run-old".into())),
                    (
                        "requestMessageIds".into(),
                        JsonValue::Array(vec![JsonValue::String("usage-27-o1".into())]),
                    ),
                    (
                        "tokensIn".into(),
                        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(11)),
                    ),
                    (
                        "tokensOut".into(),
                        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(5)),
                    ),
                ]),
            },
        )
        .expect("seed old turn");
    let (value, rows) = report_rows(&context, "agent");
    assert_eq!(rows.len(), 1, "one agent group: {value}");
    assert_eq!(rows[0]["input_tokens"], 11);
    assert_eq!(rows[0]["input_tokens_reason"], "none");
    assert!(
        rows[0]["cache_read_tokens"].is_null(),
        "an old row without cache data must not claim zero: {value}"
    );
    assert_eq!(
        rows[0]["cache_read_tokens_reason"],
        "cached_input_not_recorded"
    );
    let binary_rows = binary_report_rows(&context, "agent");
    assert_eq!(binary_rows[0]["input_tokens"], 11);
    assert!(binary_rows[0]["cache_read_tokens"].is_null());
    assert_eq!(
        binary_rows[0]["cache_read_tokens_reason"],
        "cached_input_not_recorded"
    );
    assert!(rows[0]["requests"].is_null());
    assert_eq!(
        rows[0]["requests_reason"],
        "usage_turn_breakdown_not_recorded"
    );
    seed_agent(&context, "codex-unknown", CODEX_RUNTIME);
    record_turn(
        &context,
        "codex-unknown",
        CODEX_RUNTIME,
        "usage-27-unknown",
        1_767_225_600,
    );
    let store = state.project_store(PROJECT).unwrap();
    let mut unknown = store
        .get("host-run-records", "run:old:turn-1")
        .unwrap()
        .unwrap()
        .fields;
    unknown.insert("agentId".into(), JsonValue::String("codex-unknown".into()));
    unknown.insert("turnId".into(), JsonValue::String("turn-unknown".into()));
    unknown.insert(
        "requestMessageIds".into(),
        JsonValue::Array(vec![JsonValue::String("usage-27-unknown".into())]),
    );
    unknown.remove("tokensIn");
    unknown.remove("tokensOut");
    store
        .insert(
            "host-run-records",
            &InsertRecord {
                id: "run:old:turn-unknown".into(),
                fields: unknown,
            },
        )
        .unwrap();
    let binary_rows = binary_report_rows(&context, "agent");
    let unknown = binary_rows
        .iter()
        .find(|row| row["group"] == "codex-unknown")
        .expect("unknown agent");
    assert!(unknown["input_tokens"].is_null(), "{unknown}");
    assert!(unknown["cache_read_tokens"].is_null(), "{unknown}");
    assert!(unknown["output_tokens"].is_null(), "{unknown}");
}

#[test]
fn livegc_words_usage_before_any_setup_names_setup() {
    // Usage belongs to set-up runtimes: `usage --runtime` with
    // nothing set up names the true cause and `wefton setup` (EN + ZH).
    let (dir, context) = service_setup("words-usage");
    seed_project(&context);
    let argv = words(&[
        "usage",
        "--project",
        PROJECT,
        "--actor",
        ACTOR,
        "--runtime",
        "meta.muse",
    ]);
    let handlers = wefton::n01_commands::handlers();
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let outcome = wefton_cli::compose::run_installed_command_with_handlers(
        &argv,
        context.clone(),
        version_handler,
        &handlers,
        &mut stdout,
        &mut stderr,
    );
    let failure = match outcome {
        Ok(code) => panic!("unset-up usage must refuse, got {code:?}"),
        Err(failure) => failure,
    };
    assert_eq!(
        failure.cause.details.get("reason"),
        Some(&JsonValue::String("usage_runtime_not_setup".into())),
    );
    for needle in [
        "runtime 'meta.muse' is not set up",
        "no runtime is set up",
        "wefton setup --runtime meta.muse",
        "尚未設定",
    ] {
        assert!(
            failure.cause.message.contains(needle),
            "{}",
            failure.cause.message
        );
    }
    let _ = dir;
}

#[test]
fn livegc_words_usage_for_other_runtime_names_the_setup() {
    // The requested runtime is not set up while another is: the cause
    // names both and the setup command for the requested one.
    let (dir, context) = service_setup("words-other");
    seed_project(&context);
    seed_setup_runtimes(&context, &["meta.muse"]);
    let argv = words(&[
        "usage",
        "--project",
        PROJECT,
        "--actor",
        ACTOR,
        "--runtime",
        "openai.codex",
    ]);
    let (outcome, _, _) = installed_report(&argv, &context);
    let failure = match outcome {
        Ok(code) => panic!("unset-up runtime must refuse, got {code:?}"),
        Err(failure) => failure,
    };
    assert_eq!(
        failure.cause.details.get("reason"),
        Some(&JsonValue::String("usage_runtime_not_setup".into())),
    );
    for needle in [
        "runtime 'openai.codex' is not set up",
        "set up: meta.muse",
        "wefton setup --runtime openai.codex",
        "尚未設定",
    ] {
        assert!(
            failure.cause.message.contains(needle),
            "{}",
            failure.cause.message
        );
    }
    let _ = dir;
}

const MUSE_RUNTIME: &str = "meta.muse";
const PI_RUNTIME: &str = "pi.pi";

/// Set-up runtimes for usage tests: READY registry rows with a real
/// executable file each, so the production capabilities check passes.
/// No seats, no sign-ins, no launches.
fn seed_setup_runtimes(context: &GlobalContext, runtimes: &[&str]) {
    seed_setup_runtimes_with_state(
        context,
        &runtimes
            .iter()
            .map(|runtime| (*runtime, "READY"))
            .collect::<Vec<_>>(),
    );
}

/// Set-up runtimes with explicit inventory states.
fn seed_setup_runtimes_with_state(context: &GlobalContext, runtimes: &[(&str, &str)]) {
    let runtimes_dir = context.data_dir.join("runtimes");
    std::fs::create_dir_all(&runtimes_dir).expect("runtimes dir");
    let mut entries = Vec::new();
    for (runtime, state) in runtimes {
        let exe = context
            .data_dir
            .join(format!("bin-{}", runtime.replace('.', "-")));
        std::fs::write(&exe, "#!/bin/sh\nexit 0\n").expect("fake runtime program");
        entries.push(serde_json::json!({
            "id": runtime,
            "state": state,
            "path": exe.to_str().unwrap(),
            "plugin_version": "v",
            "digest": "",
        }));
    }
    std::fs::write(
        runtimes_dir.join("registry.json"),
        serde_json::json!({"version": 1, "runtimes": entries}).to_string(),
    )
    .expect("registry");
}

/// One successful quota read stored under a runtime's sign-in
/// binding, the same binding the usage query reads.
fn record_signin_reading(
    context: &GlobalContext,
    runtime: &str,
    used: f64,
    remaining: f64,
    reset_secs: u64,
) {
    let factories = wefton::n01_service_factories();
    let set = match wefton_cli::compose::compose(&factories, context, None) {
        Ok(set) => set,
        Err(failure) => panic!(
            "production compose for seeding: {} ({:?})",
            failure.cause.message, failure.cause.code
        ),
    };
    let state = set
        .state_inputs()
        .expect("production state inputs")
        .state
        .clone();
    let now = std::time::SystemTime::now();
    let binding = wefton_usage::report_service::signin_binding(
        PROJECT,
        runtime,
        &wefton_feature_ports::plugins::ManifestEntry {
            id: runtime.into(),
            state: wefton_contracts::proto_vocab::PluginState::Ready,
            path: None,
            plugin_version: "v".into(),
            digest: String::new(),
            command: None,
            serve: false,
            report_tested_at: None,
            report_status: None,
            fixture: false,
            manifest: JsonValue::Null,
        },
        now,
    );
    let quota = wefton_contracts::usage_records::QuotaIdentity {
        project_id: PROJECT.into(),
        runtime_or_route_id: runtime.into(),
        opaque_source_id: binding.opaque_source_binding.clone(),
        pool: "pool".into(),
        window: "weekly".into(),
        model_scope: None,
    };
    let read = wefton_usage_rules::read_parse::NormalizedRead {
        windows: vec![wefton_usage_rules::read_parse::NormalizedWindow {
            quota,
            used_percent: Some(used),
            remaining_percent: Some(remaining),
            reset_at_utc: Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(reset_secs)),
            reset_semantics: wefton_contracts::usage_records::ResetSemantics::Unknown,
            basis: wefton_contracts::usage_records::MeasurementBasis::Measured,
        }],
        completeness: wefton_contracts::usage_records::ReadingCompleteness::Complete,
        missing: Vec::new(),
        reason: None,
        stage: None,
    };
    let reads = wefton_usage::read_state::read_state(state.clone());
    wefton_usage::read_state::record_read(&reads, &binding, &read, now).expect("record reading");
    // The stored read is a success: the health must say so, or the
    // answer would render as a failure.
    let health = wefton_usage::health::health_episodes(state.clone(), set.handles());
    wefton_usage::health::record_attempt(&health, &binding, &read, now).expect("record attempt");
}

#[test]
fn livegc_usage_no_seat_with_setup_runtime_answers() {
    // No seat at all: the set-up runtime still answers, naming its
    // runtime, its window with used, left and reset, and the age.
    let (dir, context) = service_setup("usage-no-seat");
    seed_project(&context);
    seed_setup_runtimes(&context, &[MUSE_RUNTIME]);
    record_signin_reading(&context, MUSE_RUNTIME, 42.0, 58.0, 1_767_312_000);
    let argv = words(&["usage", "--project", PROJECT, "--actor", ACTOR]);
    let (outcome, stdout, _) = installed_report(&argv, &context);
    expect_exit(
        &outcome,
        wefton_cli::cli_output::ExitCode::Success,
        "unseated usage answers",
    );
    let text = String::from_utf8(stdout).expect("usage output is UTF-8");
    for needle in [
        MUSE_RUNTIME,
        "pool=pool",
        "window=weekly",
        "42.0%",
        "58.0%",
        "age=",
        "已用",
    ] {
        assert!(text.contains(needle), "{text}");
    }
    let argv = words(&["usage", "--project", PROJECT, "--actor", ACTOR, "--json"]);
    let (outcome, stdout, _) = installed_report(&argv, &context);
    expect_exit(
        &outcome,
        wefton_cli::cli_output::ExitCode::Success,
        "unseated usage answers as JSON",
    );
    let value: serde_json::Value = serde_json::from_slice(&stdout).expect("usage prints JSON");
    assert_eq!(value["exit"], 0);
    let runtimes = value["runtimes"].as_array().expect("runtimes array");
    assert_eq!(runtimes.len(), 1, "{value}");
    assert_eq!(runtimes[0]["runtime"], MUSE_RUNTIME);
    let windows = runtimes[0]["windows"].as_array().expect("windows array");
    assert_eq!(windows.len(), 1, "{value}");
    assert_eq!(windows[0]["pool"], "pool");
    assert_eq!(windows[0]["window"], "weekly");
    assert_eq!(windows[0]["usedPercent"], 42.0);
    assert_eq!(windows[0]["remainingPercent"], 58.0);
    assert_eq!(windows[0]["resetAtUnixSeconds"], 1_767_312_000u64);
    assert!(windows[0]["measuredAtUnixSeconds"].is_number(), "{value}");
    assert!(windows[0]["ageSecs"].is_number(), "{value}");
    assert!(runtimes[0]["unreadable"].is_null(), "{value}");
    let _ = dir;
}

#[test]
fn livegc_usage_two_seats_of_one_runtime_answer_once() {
    // Two seats of one runtime: one answer for the runtime, not one
    // per seat.
    let (dir, context) = service_setup("usage-two-seats");
    seed_project(&context);
    seed_setup_runtimes(&context, &[MUSE_RUNTIME]);
    seed_agent(&context, "seat-1", MUSE_RUNTIME);
    seed_agent(&context, "seat-2", MUSE_RUNTIME);
    record_signin_reading(&context, MUSE_RUNTIME, 10.0, 90.0, 1_767_312_000);
    let argv = words(&["usage", "--project", PROJECT, "--actor", ACTOR, "--json"]);
    let (outcome, stdout, _) = installed_report(&argv, &context);
    expect_exit(
        &outcome,
        wefton_cli::cli_output::ExitCode::Success,
        "two seats answer once",
    );
    let value: serde_json::Value = serde_json::from_slice(&stdout).expect("usage prints JSON");
    let runtimes = value["runtimes"].as_array().expect("runtimes array");
    assert_eq!(runtimes.len(), 1, "one answer for two seats: {value}");
    assert_eq!(runtimes[0]["runtime"], MUSE_RUNTIME);
    assert_eq!(runtimes[0]["windows"].as_array().map(Vec::len), Some(1));
    let _ = dir;
}

#[test]
fn livegc_usage_two_runtimes_answer_each() {
    // Two set-up runtimes: one answer each, both naming their windows.
    let (dir, context) = service_setup("usage-two-runtimes");
    seed_project(&context);
    seed_setup_runtimes(&context, &[MUSE_RUNTIME, CODEX_RUNTIME]);
    record_signin_reading(&context, MUSE_RUNTIME, 42.0, 58.0, 1_767_312_000);
    record_signin_reading(&context, CODEX_RUNTIME, 7.0, 93.0, 1_767_320_000);
    let argv = words(&["usage", "--project", PROJECT, "--actor", ACTOR, "--json"]);
    let (outcome, stdout, _) = installed_report(&argv, &context);
    expect_exit(
        &outcome,
        wefton_cli::cli_output::ExitCode::Success,
        "two runtimes answer",
    );
    let value: serde_json::Value = serde_json::from_slice(&stdout).expect("usage prints JSON");
    let runtimes = value["runtimes"].as_array().expect("runtimes array");
    assert_eq!(runtimes.len(), 2, "{value}");
    let mut ids: Vec<&str> = runtimes
        .iter()
        .map(|entry| entry["runtime"].as_str().unwrap_or_default())
        .collect();
    ids.sort_unstable();
    assert_eq!(ids, [MUSE_RUNTIME, CODEX_RUNTIME]);
    for entry in runtimes {
        assert_eq!(
            entry["windows"].as_array().map(Vec::len),
            Some(1),
            "{value}"
        );
        // Muse's usage only its turns report, so the stored reading
        // answers cleanly; Codex probes beside its turns, and the
        // stub program's live read fails, so its stored reading
        // answers beside the failure just now.
        if entry["runtime"] == CODEX_RUNTIME {
            assert!(
                entry["unreadable"]
                    .as_str()
                    .is_some_and(|line| line.contains("failed")),
                "{value}"
            );
        } else {
            assert!(entry["unreadable"].is_null(), "{value}");
        }
    }
    let _ = dir;
}

/// One stored API key: a route by its own name with the default day
/// limit. No keyring, no network, no launches.
fn seed_api_route(context: &GlobalContext, provider: &str, model: &str) {
    let factories = wefton::n01_service_factories();
    let set = match wefton_cli::compose::compose(&factories, context, None) {
        Ok(set) => set,
        Err(failure) => panic!(
            "production compose for seeding: {} ({:?})",
            failure.cause.message, failure.cause.code
        ),
    };
    let state = set
        .state_inputs()
        .expect("production state inputs")
        .state
        .clone();
    state
        .store()
        .insert(
            wefton_usage::api_route::PROVIDERS,
            &wefton_state_ports::store::InsertRecord {
                id: provider.into(),
                fields: [("model".to_owned(), JsonValue::String(model.into()))].into(),
            },
        )
        .expect("seed api route");
}

#[test]
fn livegc_usage_pi_shows_api_route_limits() {
    // pi has no sign-in: its line shows the limits of the person's API
    // routes, one day window per route with today against the limit.
    let (dir, context) = service_setup("usage-pi");
    seed_project(&context);
    seed_setup_runtimes(&context, &[PI_RUNTIME]);
    seed_api_route(&context, "openrouter", "x/model");
    let argv = words(&["usage", "--project", PROJECT, "--actor", ACTOR, "--json"]);
    let (outcome, stdout, _) = installed_report(&argv, &context);
    expect_exit(
        &outcome,
        wefton_cli::cli_output::ExitCode::Success,
        "pi answers its route limits",
    );
    let value: serde_json::Value = serde_json::from_slice(&stdout).expect("usage prints JSON");
    let runtimes = value["runtimes"].as_array().expect("runtimes array");
    assert_eq!(runtimes.len(), 1, "{value}");
    assert_eq!(runtimes[0]["runtime"], PI_RUNTIME);
    let windows = runtimes[0]["windows"].as_array().expect("windows array");
    assert_eq!(windows.len(), 1, "{value}");
    assert_eq!(windows[0]["pool"], "openrouter");
    assert_eq!(windows[0]["window"], "day");
    assert_eq!(windows[0]["usedPercent"], 0.0);
    assert_eq!(windows[0]["remainingPercent"], 100.0);
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_secs())
        .unwrap_or(0);
    assert_eq!(
        windows[0]["resetAtUnixSeconds"],
        wefton_foundation::local_time::next_local_day(now_secs),
        "{value}"
    );
    assert!(runtimes[0]["unreadable"].is_null(), "{value}");
    let _ = dir;
}

#[test]
fn livegc_usage_pi_without_routes_names_api_route_set() {
    // pi is set up but no API route is configured: one sentence with
    // why and what to type.
    let (dir, context) = service_setup("usage-pi-bare");
    seed_project(&context);
    seed_setup_runtimes(&context, &[PI_RUNTIME]);
    let argv = words(&["usage", "--project", PROJECT, "--actor", ACTOR]);
    let (outcome, stdout, _) = installed_report(&argv, &context);
    expect_exit(
        &outcome,
        wefton_cli::cli_output::ExitCode::RuntimeFailure,
        "an unreadable pi keeps exit 1",
    );
    let text = String::from_utf8(stdout).expect("usage output is UTF-8");
    for needle in [
        PI_RUNTIME,
        "no API routes are configured",
        "wefton api-route set",
        "--provider",
        "尚未設定任何 API 路由",
    ] {
        assert!(text.contains(needle), "{text}");
    }
    let _ = dir;
}

#[test]
fn livegc_usage_unreadable_runtime_names_why_and_retry() {
    // One runtime reads, one never did: the answer carries both, the
    // unreadable one as one sentence with why and what to type.
    let (dir, context) = service_setup("usage-unreadable");
    seed_project(&context);
    seed_setup_runtimes(&context, &[MUSE_RUNTIME, CODEX_RUNTIME]);
    record_signin_reading(&context, MUSE_RUNTIME, 42.0, 58.0, 1_767_312_000);
    let argv = words(&["usage", "--project", PROJECT, "--actor", ACTOR]);
    let (outcome, stdout, _) = installed_report(&argv, &context);
    expect_exit(
        &outcome,
        wefton_cli::cli_output::ExitCode::Success,
        "one readable runtime keeps exit 0",
    );
    let text = String::from_utf8(stdout).expect("usage output is UTF-8");
    assert!(text.contains(MUSE_RUNTIME), "{text}");
    assert!(text.contains("42.0%"), "{text}");
    for needle in [
        CODEX_RUNTIME,
        "reported by its turns",
        "wefton usage --project",
        "--runtime openai.codex",
        "回合回報",
    ] {
        assert!(text.contains(needle), "{text}");
    }
    let _ = dir;
}

#[test]
fn livegc_words_leader_acquire_without_a_seat_names_the_spawn() {
    // LIVE-GROK 12-25 G-3: `leader acquire` without a seat names the
    // true cause and the complete `agent spawn --role leader` command.
    let (dir, context) = service_setup("words-leader");
    seed_project(&context);
    let argv = words(&["leader", "acquire", "--project", PROJECT, "--actor", ACTOR]);
    let handlers = wefton::n01_commands::handlers();
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let outcome = wefton_cli::compose::run_installed_command_with_handlers(
        &argv,
        context.clone(),
        version_handler,
        &handlers,
        &mut stdout,
        &mut stderr,
    );
    match outcome {
        Ok(wefton_cli::cli_output::ExitCode::UsageError) => {}
        Ok(other) => panic!("seatless acquire must refuse, got exit {other:?}"),
        Err(failure) => panic!(
            "seatless acquire is a usage error, got error {} ({:?})",
            failure.cause.message, failure.cause.code
        ),
    }
    let stderr_text = String::from_utf8_lossy(&stderr);
    for needle in [
        "no leader agent",
        "agent spawn",
        "--role leader",
        "--seat",
        "leader acquire",
        "沒有 leader agent",
    ] {
        assert!(stderr_text.contains(needle), "{stderr_text}");
    }
    let _ = dir;
}

fn seed_policy(context: &GlobalContext) {
    use wefton_state_ports::store::InsertRecord;
    let factories = wefton::n01_service_factories();
    let set = match wefton_cli::compose::compose(&factories, context, None) {
        Ok(set) => set,
        Err(failure) => panic!(
            "production compose for seeding: {} ({:?})",
            failure.cause.message, failure.cause.code
        ),
    };
    let state = set.state_inputs().expect("state inputs").state.clone();
    let entry = |cli: &str, model: &str, efforts: &[&str], source: Option<&str>| {
        let mut fields = vec![
            ("cli".to_owned(), JsonValue::String(cli.into())),
            ("model".into(), JsonValue::String(model.into())),
            (
                "efforts".into(),
                JsonValue::Array(
                    efforts
                        .iter()
                        .map(|effort| JsonValue::String((*effort).into()))
                        .collect(),
                ),
            ),
            ("cliId".into(), JsonValue::String(model.into())),
        ];
        if let Some(source) = source {
            fields.push(("discovery_source".into(), JsonValue::String(source.into())));
        }
        JsonValue::Object(fields.into_iter().collect())
    };
    let mut fields = std::collections::BTreeMap::new();
    fields.insert(
        "assignments".into(),
        JsonValue::Object([("leader".into(), JsonValue::Null)].into()),
    );
    fields.insert(
        "catalog".into(),
        JsonValue::Array(vec![
            entry(
                "copilot",
                "model-current",
                &["low", "medium", "high", "xhigh", "max"],
                Some("session current model"),
            ),
            entry(
                "copilot",
                "model-other",
                &["low", "medium", "high", "xhigh", "max"],
                None,
            ),
            entry(
                "grok",
                "model-g",
                &["low", "high"],
                Some("session model setting"),
            ),
        ]),
    );
    fields.insert(
        "revision".into(),
        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1)),
    );
    state
        .store()
        .insert(
            "model-policy",
            &InsertRecord {
                id: "policy".into(),
                fields,
            },
        )
        .expect("seed policy insert");
}

#[test]
fn livegc_g5_models_list_shows_known_levels_with_their_source() {
    // Levels show for the models they are known for, with the source
    // that told them; any other row of those runtimes reads "not told
    // by <runtime>; checked at the start of a turn", never a copy.
    let (dir, context) = service_setup("words-models");
    seed_project(&context);
    seed_policy(&context);
    let argv = words(&["models", "list", "--json"]);
    let handlers = wefton::n01_commands::handlers();
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let outcome = wefton_cli::compose::run_installed_command_with_handlers(
        &argv,
        context.clone(),
        version_handler,
        &handlers,
        &mut stdout,
        &mut stderr,
    );
    match outcome {
        Ok(wefton_cli::cli_output::ExitCode::Success) => {}
        Ok(other) => panic!("models list must succeed, got exit {other:?}"),
        Err(failure) => panic!(
            "models list must succeed, got {} ({:?})",
            failure.cause.message, failure.cause.code
        ),
    }
    let value: serde_json::Value = serde_json::from_slice(&stdout).expect("models JSON");
    let models = value["models"].as_array().expect("models array");
    assert_eq!(models.len(), 3);
    let row = |model: &str| {
        models
            .iter()
            .find(|row| row["model"] == model)
            .unwrap_or_else(|| panic!("{model} row: {value}"))
    };
    let current = row("model-current");
    assert!(
        !current["efforts"].as_array().expect("levels").is_empty(),
        "{current}"
    );
    assert_eq!(current["effortsSource"], "session/new current model");
    assert!(current.get("effortsUnknown").is_none(), "{current}");
    let other = row("model-other");
    assert_eq!(other["efforts"], serde_json::json!([]));
    assert_eq!(other["effortsUnknown"], serde_json::json!(true));
    assert!(other.get("effortsSource").is_none(), "{other}");
    let grok = row("model-g");
    assert!(grok.get("effortsUnknown").is_none(), "{grok}");
    assert!(
        !grok["efforts"].as_array().expect("grok efforts").is_empty(),
        "{grok}"
    );
    assert_eq!(grok["effortsSource"], "session/new model setting");
    let argv = words(&["models", "list"]);
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let outcome = wefton_cli::compose::run_installed_command_with_handlers(
        &argv,
        context.clone(),
        version_handler,
        &handlers,
        &mut stdout,
        &mut stderr,
    );
    match outcome {
        Ok(wefton_cli::cli_output::ExitCode::Success) => {}
        Ok(other) => panic!("models list must succeed, got exit {other:?}"),
        Err(failure) => panic!(
            "models list must succeed, got {} ({:?})",
            failure.cause.message, failure.cause.code
        ),
    }
    let text = String::from_utf8(stdout).expect("models text is UTF-8");
    assert!(text.contains("(session/new current model)"), "{text}");
    for needle in [
        "not told by copilot; checked at the start of a turn",
        "未由 copilot 告知",
    ] {
        assert!(text.contains(needle), "{text}");
    }
    let _ = dir;
}

#[test]
fn livegc_usage_not_ready_runtime_has_its_line() {
    // A set-up runtime that is not ready still has its line, with
    // the reason: the ready runtime answers, the disabled one names
    // its state and the setup to finish.
    let (dir, context) = service_setup("usage-not-ready");
    seed_project(&context);
    seed_setup_runtimes_with_state(
        &context,
        &[(MUSE_RUNTIME, "READY"), (CODEX_RUNTIME, "DISABLED")],
    );
    record_signin_reading(&context, MUSE_RUNTIME, 42.0, 58.0, 1_767_312_000);
    let argv = words(&["usage", "--project", PROJECT, "--actor", ACTOR]);
    let (outcome, stdout, _) = installed_report(&argv, &context);
    expect_exit(
        &outcome,
        wefton_cli::cli_output::ExitCode::Success,
        "a ready runtime still answers beside a disabled one",
    );
    let text = String::from_utf8(stdout).expect("usage output is UTF-8");
    for needle in [
        MUSE_RUNTIME,
        "42.0%",
        CODEX_RUNTIME,
        "not ready",
        "disabled",
        "尚未就緒",
        "setup --runtime openai.codex",
    ] {
        assert!(text.contains(needle), "{text}");
    }
    let argv = words(&["usage", "--project", PROJECT, "--actor", ACTOR, "--json"]);
    let (outcome, stdout, _) = installed_report(&argv, &context);
    expect_exit(
        &outcome,
        wefton_cli::cli_output::ExitCode::Success,
        "not-ready JSON answers",
    );
    let value: serde_json::Value = serde_json::from_slice(&stdout).expect("usage prints JSON");
    let runtimes = value["runtimes"].as_array().expect("runtimes array");
    assert_eq!(runtimes.len(), 2, "{value}");
    let codex = runtimes
        .iter()
        .find(|entry| entry["runtime"] == CODEX_RUNTIME)
        .expect("the disabled runtime answers");
    assert_eq!(codex["windows"].as_array().map(Vec::len), Some(0));
    assert!(
        codex["unreadable"]
            .as_str()
            .is_some_and(|line| line.contains("disabled")),
        "{value}"
    );
    let _ = dir;
}

#[test]
fn livegc_usage_only_not_ready_runtime_is_not_no_setup() {
    // Alone, a set-up but not ready runtime is not "no setup": it
    // has its line with the reason, and the command fails because
    // nothing could be read.
    let (dir, context) = service_setup("usage-only-not-ready");
    seed_project(&context);
    seed_setup_runtimes_with_state(&context, &[(CODEX_RUNTIME, "DISABLED")]);
    let argv = words(&["usage", "--project", PROJECT, "--actor", ACTOR]);
    let (outcome, stdout, _) = installed_report(&argv, &context);
    expect_exit(
        &outcome,
        wefton_cli::cli_output::ExitCode::RuntimeFailure,
        "nothing readable fails",
    );
    let text = String::from_utf8(stdout).expect("usage output is UTF-8");
    for needle in [CODEX_RUNTIME, "not ready", "disabled"] {
        assert!(text.contains(needle), "{text}");
    }
    assert!(!text.contains("no runtime is set up"), "{text}");
    let _ = dir;
}

#[test]
fn livegc_usage_stale_reading_shows_old_value_and_failure() {
    // Codex probes beside its turns; the stub program's live read
    // fails, so the answer shows both the last stored reading with
    // its age and that the read just now failed and why.
    let (dir, context) = service_setup("usage-stale");
    seed_project(&context);
    seed_setup_runtimes(&context, &[CODEX_RUNTIME]);
    record_signin_reading(&context, CODEX_RUNTIME, 7.0, 93.0, 1_767_320_000);
    let argv = words(&["usage", "--project", PROJECT, "--actor", ACTOR]);
    let (outcome, stdout, _) = installed_report(&argv, &context);
    expect_exit(
        &outcome,
        wefton_cli::cli_output::ExitCode::Success,
        "a stale reading still answers",
    );
    let text = String::from_utf8(stdout).expect("usage output is UTF-8");
    for needle in [
        CODEX_RUNTIME,
        "7.0%",
        "93.0%",
        "age=",
        "the read just now failed",
        "last stored reading",
    ] {
        assert!(text.contains(needle), "{text}");
    }
    let argv = words(&["usage", "--project", PROJECT, "--actor", ACTOR, "--json"]);
    let (outcome, stdout, _) = installed_report(&argv, &context);
    expect_exit(
        &outcome,
        wefton_cli::cli_output::ExitCode::Success,
        "stale JSON answers",
    );
    let value: serde_json::Value = serde_json::from_slice(&stdout).expect("usage prints JSON");
    let runtimes = value["runtimes"].as_array().expect("runtimes array");
    assert_eq!(runtimes.len(), 1, "{value}");
    assert_eq!(runtimes[0]["windows"].as_array().map(Vec::len), Some(1));
    assert_eq!(runtimes[0]["windows"][0]["usedPercent"], 7.0);
    assert!(
        runtimes[0]["unreadable"]
            .as_str()
            .is_some_and(|line| line.contains("failed")),
        "{value}"
    );
    let _ = dir;
}

#[test]
fn codex_usage_shows_community_reset_notice_for_high_week_and_hold() {
    use wefton_usage::runtime_holds::{self, HoldKey, HoldKind, RuntimeHold};
    let notice = wefton_usage_rules::present::CODEX_RESET_NOTICE;
    for (used, held) in [(91.0, false), (7.0, true)] {
        let (_dir, context) = service_setup("codex-reset-notice");
        seed_project(&context);
        seed_setup_runtimes(&context, &[CODEX_RUNTIME]);
        record_signin_reading(&context, CODEX_RUNTIME, used, 100.0 - used, 4_102_444_800);
        if held {
            let set =
                wefton_cli::compose::compose(&wefton::n01_service_factories(), &context, None)
                    .unwrap_or_else(|failure| panic!("compose: {}", failure.cause.message));
            let state = set.state_inputs().unwrap().state.clone();
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis() as u64;
            runtime_holds::set(
                state.store(),
                RuntimeHold {
                    key: HoldKey::new(CODEX_RUNTIME, "default").unwrap(),
                    set_at: now,
                    reason: "quota".into(),
                    kind: HoldKind::Quota {
                        reset_at: Some(now + 60_000),
                    },
                    notice_sent: false,
                },
                ACTOR,
                &mut || Ok(()),
            )
            .unwrap();
        }
        let run = |json: bool| {
            let mut command = wefton_testkit::wefton_command_from("/bin/sh");
            command
                .args(["-c", "umask 0002; exec \"$@\"", "codex-usage-test"])
                .arg(env!("CARGO_BIN_EXE_wefton"))
                .args(["usage", "--project", PROJECT, "--actor", ACTOR])
                .arg("--data-dir")
                .arg(&context.data_dir);
            if json {
                command.arg("--json");
            }
            let output = crate::harness::ext::run_command_timeout(
                &mut command,
                std::time::Duration::from_secs(45),
            )
            .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            output.stdout
        };
        let text = String::from_utf8(run(false)).unwrap();
        assert_eq!(text.matches(notice).count(), 1, "{text}");
        let value: serde_json::Value = serde_json::from_slice(&run(true)).unwrap();
        assert!(value.to_string().contains("codex-reset.com"), "{value}");
    }
}

#[cfg(feature = "test-runtime")]
#[test]
fn livegc_turn_sample_answers_on_every_surface() {
    // One name for a runtime's sign-in: a turn of the stand-in tells
    // its limits through the production turn writer, and `wefton
    // usage`, `usage status`, `usage report` and the quota hold all
    // show the same numbers — for a runtime read beside its turns
    // (Codex) and for one whose live reading is not allowed on Linux
    // (Muse, whose usage only its turns report).
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use wefton_contracts::proto_vocab::ContextPolicy;
    use wefton_contracts::turn_contract::{
        TurnDeadline, TurnEvent, TurnRequest, default_turn_timeouts,
    };
    use wefton_execution_ports::process::ProcessPort;
    use wefton_execution_ports::transport::{
        LaunchScope, RuntimeOpenRequest, RuntimeWriteAccess, TransportPort,
    };
    use wefton_feature_ports::compose::{service_graph, service_handles};
    use wefton_feature_ports::policy::PolicyService;
    use wefton_feature_ports::usage::UsageService;
    use wefton_process::tree_supervision::native_tree_supervisor;
    use wefton_transports::acp_driver::{
        AcpSessionConfig, ModelVia, open_acp_transport, steer_acceptance_window_ms,
    };

    let (dir, context) = service_setup("usage-turn-sample");
    seed_project(&context);
    seed_setup_runtimes(&context, &[MUSE_RUNTIME, CODEX_RUNTIME]);
    seed_agent(&context, "codex-1", CODEX_RUNTIME);
    seed_agent(&context, "muse-1", MUSE_RUNTIME);

    // A turn of the stand-in tells its limits on the progress stream.
    let fake = std::path::PathBuf::from(env!("CARGO_BIN_EXE_wefton-fake-acp"));
    assert!(fake.is_file(), "fake ACP bin missing at {fake:?}");
    let graph = service_graph(1).expect("service graph builds");
    let policy: Arc<dyn PolicyService> = Arc::new(service_handles(&graph));
    let pid_file = std::env::temp_dir().join(format!(
        "wefton-fake-acp-turn-usage-{}.pid",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&pid_file);
    let mut parent: BTreeMap<String, String> = BTreeMap::new();
    let mut env_from: BTreeMap<String, String> = BTreeMap::new();
    parent.insert(
        "FAKE_ACP_PID_FILE".into(),
        pid_file.to_string_lossy().into_owned(),
    );
    env_from.insert("FAKE_ACP_PID_FILE".into(), "FAKE_ACP_PID_FILE".into());
    let process = native_tree_supervisor(false)
        .with_launch_cancellation(
            "acp-turn-usage",
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
        )
        .expect("production process accepts a cancellation binding");
    let config = AcpSessionConfig {
        command: fake.to_string_lossy().into_owned(),
        argv: vec!["turn_usage".into()],
        cwd: std::env::temp_dir(),
        env_from,
        env_literals: BTreeMap::new(),
        model: None,
        model_via: ModelVia::SetModel,
        write: false,
        permission_mode: None,
        resume_session_id: None,
        steer_via: None,
        steer_acceptance_ms: steer_acceptance_window_ms(),
        read_roots: Vec::new(),
        allow_all_permissions: false,
        mcp_servers: Vec::new(),
        usage_sources: Vec::new(),
        resume_supported: None,
    };
    let adapter = open_acp_transport(
        process,
        parent,
        policy,
        Arc::new(wefton_foundation::redact::held_value_registry()),
        config,
        Box::new(|_| {}),
    )
    .expect("ACP transport constructs");
    let session = adapter
        .open_runtime(&RuntimeOpenRequest {
            account_login_ref: None,
            retained_backend: None,
            prepared_windows_muse: None,
            scope: LaunchScope {
                project_id: "project".into(),
                agent_id: "agent".into(),
                session_id: "session-turn-usage".into(),
                mode: RuntimeWriteAccess::Read,
            },
            runtime_id: "acp".into(),
            mode: "default".into(),
            plugin_version: "1".into(),
            model: None,
            effort: None,
            write_access: RuntimeWriteAccess::Read,
            cwd: std::env::temp_dir(),
            deadline: TurnDeadline {
                expires_at: Instant::now() + Duration::from_secs(60),
                cleanup_budget: Duration::from_secs(3),
            },
            cancellation_ref: "acp-turn-usage".into(),
            session_id: None,
            compact: false,
        })
        .expect("fake CLI opens");
    let mut events = Vec::new();
    let result = adapter
        .send_turn(
            &TurnRequest {
                effort: None,
                project_id: "project".into(),
                agent_id: "agent".into(),
                message_id: "fixture-message".into(),
                turn_id: "fixture-turn".into(),
                runtime_session_id: session,
                context_policy: ContextPolicy::Fresh,
                text: "fixture".into(),
                prompt_member_ids: vec!["fixture-message".into()],
                timeouts: default_turn_timeouts(),
                deadline: TurnDeadline {
                    expires_at: Instant::now() + Duration::from_secs(60),
                    cleanup_budget: Duration::from_secs(3),
                },
                cancellation_ref: "acp-turn-usage".into(),
            },
            &mut |event: TurnEvent| events.push(event),
        )
        .expect("the stand-in turn completes");
    assert!(result.ok, "the usage turn answers");
    let _ = std::fs::remove_file(&pid_file);

    // The production turn writer records what the turn told, under
    // each runtime's registry binding.
    let factories = wefton::n01_service_factories();
    let set = match wefton_cli::compose::compose(&factories, &context, None) {
        Ok(set) => set,
        Err(failure) => panic!(
            "production compose for the turn writer: {} ({:?})",
            failure.cause.message, failure.cause.code
        ),
    };
    let state = set
        .state_inputs()
        .expect("production state inputs")
        .state
        .clone();
    let agents = set.handles();
    let mut told = (false, false);
    for event in &events {
        if let Some(parsed) = wefton_usage::quota_events::parse(CODEX_RUNTIME, event) {
            wefton_usage::quota_events::save(
                state.clone(),
                agents.as_ref(),
                PROJECT,
                "codex-1",
                CODEX_RUNTIME,
                &parsed,
                event.observed_at,
            )
            .expect("the turn's codex limits record");
            told.0 = true;
        }
        if let Some(parsed) = wefton_usage::quota_events::parse(MUSE_RUNTIME, event) {
            wefton_usage::quota_events::save(
                state.clone(),
                agents.as_ref(),
                PROJECT,
                "muse-1",
                MUSE_RUNTIME,
                &parsed,
                event.observed_at,
            )
            .expect("the turn's muse limits record");
            told.1 = true;
        }
    }
    assert!(told.0 && told.1, "the turn told both runtimes' limits");

    // `wefton usage` shows the turn-told numbers for both runtimes.
    let argv = words(&["usage", "--project", PROJECT, "--actor", ACTOR, "--json"]);
    let (outcome, stdout, _) = installed_report(&argv, &context);
    expect_exit(
        &outcome,
        wefton_cli::cli_output::ExitCode::Success,
        "turn-told usage answers",
    );
    let value: serde_json::Value = serde_json::from_slice(&stdout).expect("usage prints JSON");
    let runtimes = value["runtimes"].as_array().expect("runtimes array");
    assert_eq!(runtimes.len(), 2, "{value}");
    let codex = runtimes
        .iter()
        .find(|entry| entry["runtime"] == CODEX_RUNTIME)
        .expect("codex answers");
    let codex_used = codex["windows"]
        .as_array()
        .expect("codex windows")
        .iter()
        .filter_map(|window| window["usedPercent"].as_f64())
        .collect::<Vec<_>>();
    assert!(codex_used.contains(&5.0), "{value}");
    assert_eq!(
        codex["windows"][0]["resetAtUnixSeconds"], 1900000000u64,
        "{value}"
    );
    let muse = runtimes
        .iter()
        .find(|entry| entry["runtime"] == MUSE_RUNTIME)
        .expect("muse answers");
    let muse_weekly = muse["windows"]
        .as_array()
        .expect("muse windows")
        .iter()
        .find(|window| window["window"] == "weekly")
        .expect("the turn-told weekly window");
    assert_eq!(muse_weekly["usedPercent"], 100.0);
    assert_eq!(muse_weekly["resetAtUnixSeconds"], 1897811200u64);

    // `usage status` shows the same numbers.
    let argv = words(&[
        "usage",
        "status",
        "--project",
        PROJECT,
        "--actor",
        ACTOR,
        "--json",
    ]);
    let (outcome, stdout, _) = installed_report(&argv, &context);
    expect_exit(
        &outcome,
        wefton_cli::cli_output::ExitCode::Success,
        "turn-told status answers",
    );
    let status = String::from_utf8(stdout).expect("status output is UTF-8");
    for needle in [
        CODEX_RUNTIME,
        MUSE_RUNTIME,
        "5.0",
        "100.0",
        "2030-02-20T09:46:40",
        "2030-03-17T17:46:40",
    ] {
        assert!(status.contains(needle), "{status}");
    }

    // `usage report` sees the turn-told readings: no read failure.
    let argv = words(&[
        "usage",
        "report",
        "--project",
        PROJECT,
        "--actor",
        ACTOR,
        "--json",
    ]);
    let (outcome, stdout, _) = installed_report(&argv, &context);
    expect_exit(
        &outcome,
        wefton_cli::cli_output::ExitCode::Success,
        "turn-told report answers",
    );
    let report: serde_json::Value = serde_json::from_slice(&stdout).expect("report prints JSON");
    assert_eq!(report["incomplete"], false, "{report}");
    assert_eq!(
        report["diagnostics"].as_array().map(Vec::len),
        Some(0),
        "{report}"
    );

    // The quota hold shows the same reset the turn told.
    let set = match wefton_cli::compose::compose(&factories, &context, None) {
        Ok(set) => set,
        Err(failure) => panic!(
            "production compose for the hold: {} ({:?})",
            failure.cause.message, failure.cause.code
        ),
    };
    let hold = set
        .handles()
        .quota_before_turn(
            PROJECT,
            ACTOR,
            &wefton_contracts::model_ids::SeatPool::new(MUSE_RUNTIME, None, None, None),
            false,
            std::time::SystemTime::now(),
        )
        .expect("the hold check runs");
    let hold = hold.expect("the exhausted weekly window holds");
    assert_eq!(hold.runtime, MUSE_RUNTIME, "the hold is muse's");
    assert_eq!(
        hold.resets_at,
        Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1897811200)),
        "the hold shows the turn-told reset"
    );
    let codex_hold = set
        .handles()
        .quota_before_turn(
            PROJECT,
            ACTOR,
            &wefton_contracts::model_ids::SeatPool::new(CODEX_RUNTIME, None, None, None),
            false,
            std::time::SystemTime::now(),
        )
        .expect("the codex hold check runs");
    assert!(
        codex_hold.is_none(),
        "codex at 5% holds nothing: {codex_hold:?}"
    );
    let _ = dir;
}

#[test]
fn tokensave_cost_reads_task_show_and_usage() {
    use wefton_foundation::core_error::JsonNumber;
    use wefton_state_ports::store::InsertRecord;

    let (_dir, context) = service_setup("tokensave-cost");
    seed_project(&context);
    seed_codex_agent(&context);
    let set = wefton_cli::compose::compose(&wefton::n01_service_factories(), &context, None)
        .unwrap_or_else(|error| panic!("{}", error.cause.message));
    let state = &set.state_inputs().unwrap().state;
    let store = state.project_store(PROJECT).unwrap();
    let text = |value: &str| JsonValue::String(value.into());
    let number = |value| JsonValue::Number(JsonNumber::Unsigned(value));
    for task in ["known", "missing"] {
        store
            .insert(
                "tasks",
                &InsertRecord {
                    id: task.into(),
                    fields: [
                        ("projectId".into(), text(PROJECT)),
                        ("title".into(), text(task)),
                        ("state".into(), text("OPEN")),
                    ]
                    .into(),
                },
            )
            .unwrap();
        for seq in 1..=2 {
            store
                .insert(
                    "host-run-records",
                    &InsertRecord {
                        id: format!("record-{task}-{seq}"),
                        fields: [
                            ("projectId".into(), text(PROJECT)),
                            ("kind".into(), text("native-rpc")),
                            ("action".into(), text("send_turn")),
                            ("turnId".into(), text(&format!("turn-{task}-{seq}"))),
                            ("runId".into(), text("run-1")),
                            ("runtimeId".into(), text(CODEX_RUNTIME)),
                            ("agentId".into(), text("codex-1")),
                            (
                                "taskIds".into(),
                                JsonValue::Array(if task == "known" && seq == 2 {
                                    vec![text(task), text(task)]
                                } else {
                                    vec![text(task)]
                                }),
                            ),
                            ("at".into(), text("2026-01-01T00:00:00.000Z")),
                            ("tokensIn".into(), number(20)),
                            ("tokensOut".into(), number(5)),
                            ("tokensCacheRead".into(), number(11)),
                            (
                                "tokensCacheWrite".into(),
                                if task == "missing" && seq == 2 {
                                    JsonValue::Null
                                } else {
                                    number(3)
                                },
                            ),
                        ]
                        .into(),
                    },
                )
                .unwrap();
        }
    }
    // A genuinely shared turn must remain unattributed to either task.
    store
        .insert(
            "host-run-records",
            &InsertRecord {
                id: "record-shared".into(),
                fields: [
                    ("projectId".into(), text(PROJECT)),
                    ("kind".into(), text("native-rpc")),
                    ("action".into(), text("send_turn")),
                    ("turnId".into(), text("turn-shared")),
                    ("runId".into(), text("run-1")),
                    ("runtimeId".into(), text(CODEX_RUNTIME)),
                    ("agentId".into(), text("codex-1")),
                    (
                        "taskIds".into(),
                        JsonValue::Array(vec![text("known"), text("missing")]),
                    ),
                    ("at".into(), text("2026-01-01T00:00:00.000Z")),
                    ("tokensIn".into(), number(999)),
                ]
                .into(),
            },
        )
        .unwrap();
    let cli = |args: &[&str]| {
        let output = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
            .args(args)
            .args([
                "--project",
                PROJECT,
                "--actor",
                ACTOR,
                "--json",
                "--data-dir",
            ])
            .arg(&context.data_dir)
            .output()
            .unwrap();
        let value: serde_json::Value = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|err| panic!("{args:?} {err}: {output:?}"));
        assert!(output.status.success(), "{args:?} {output:?}");
        value
    };
    let check = |row: &serde_json::Value, expected| {
        assert_eq!(row["turns"], 2, "{row}");
        assert_eq!(row["result_cost"], expected, "{row}");
    };
    for (task, expected) in [("known", "77.70"), ("missing", "73.95")] {
        check(&cli(&["task", "show", task]), expected);
    }
    let usage = cli(&["usage", "report", "--group-by", "task"]);
    let scores = usage["task_costs"]
        .as_array()
        .expect("per-task usage scores");
    check(&scores[0], "77.70");
    check(&scores[1], "73.95");
    assert_eq!(cli(&["usage"])["task_costs"], usage["task_costs"]);

    assert_eq!(
        cli(&["usage", "report", "--task", "known"])["task_costs"],
        serde_json::json!([scores[0]])
    );
    // An undated turn leaves an accounting gap in the task and report views.
    store
        .update("host-run-records", "record-known-1", None, &mut |row| {
            row.fields.remove("at");
            Ok(Some(row.clone()))
        })
        .unwrap();
    let task = cli(&["task", "show", "known"]);
    assert_eq!(task.get("turns"), Some(&serde_json::Value::Null));
    assert_eq!(task["result_cost"], "not known");
    assert_eq!(task["result_cost_reason"], "usage_turn_time_unknown");
    let report = cli(&["usage", "report"]);
    assert_eq!(report.get("task_costs"), Some(&serde_json::Value::Null));
    assert_eq!(report["task_costs_reason"], "usage_turn_time_unknown");
    store
        .update("host-run-records", "record-known-1", None, &mut |row| {
            row.fields
                .insert("at".into(), text("2026-01-01T00:00:00.000Z"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    state
        .store()
        .update("projects", PROJECT, None, &mut |row| {
            let Some(JsonValue::Object(policy)) = row.fields.get_mut("policy") else {
                panic!("seeded project policy");
            };
            let Some(JsonValue::Object(limits)) = policy.get_mut("limits") else {
                panic!("seeded project limits");
            };
            limits.insert(
                "tokensave".into(),
                JsonValue::Object([("cost_scoring".into(), text("disabled"))].into()),
            );
            Ok(None)
        })
        .unwrap();
    assert!(cli(&["task", "show", "known"])["result_cost"].is_null());
    assert!(cli(&["usage", "report"])["task_costs"].is_null());
}

#[test]
fn tokensave_prefix_status_prints_one_pending_notice() {
    use wefton_state_ports::store::InsertRecord;
    let (_dir, context) = service_setup("tokensave-prefix-notice");
    seed_project(&context);
    let set = wefton_cli::compose::compose(&wefton::n01_service_factories(), &context, None)
        .unwrap_or_else(|error| panic!("{}", error.cause.message));
    let state = &set.state_inputs().unwrap().state;
    let store = state.project_store(PROJECT).unwrap();
    store
        .insert(
            "prompt-prefix-notices",
            &InsertRecord {
                id: "turn-1".into(),
                fields: [("agent".into(), JsonValue::String("seat-1".into()))].into(),
            },
        )
        .unwrap();
    let status = || {
        let output = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
            .args([
                "runner",
                "status",
                "--project",
                PROJECT,
                "--actor",
                ACTOR,
                "--json",
                "--data-dir",
            ])
            .arg(&context.data_dir)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice::<serde_json::Value>(&output.stdout).expect("runner status JSON")
    };
    assert_eq!(
        status()["promptPrefixChanges"],
        serde_json::json!([{"agentId":"seat-1", "turnId":"turn-1", "reason":"prompt_prefix_changed"}])
    );
    assert!(status()["promptPrefixChanges"].is_null());
}

fn selection_report(context: &GlobalContext, flags: &[&str], mcp: bool) -> serde_json::Value {
    let mut args = vec![
        "usage",
        "report",
        "--project",
        PROJECT,
        "--actor",
        ACTOR,
        "--json",
    ];
    args.extend_from_slice(flags);
    if mcp {
        let registry = wefton_cli::compose::installed_command_registry(
            context.clone(),
            version_handler,
            &wefton::n01_commands::handlers(),
        )
        .unwrap();
        let call = serde_json::json!({
            "jsonrpc":"2.0","id":1,"method":"tools/call",
            "params":{"name":"usage","arguments":{"args":&args[1..]}}
        });
        let mut output = Vec::new();
        let input = format!("{call}\n");
        wefton_cli::mcp_stdio::run_loop(
            &mut input.as_bytes(),
            &mut output,
            &registry,
            &|_| Ok(context.clone()),
            &wefton_cli::mcp_stdio::McpSessionConfig::unconfigured(),
        )
        .unwrap();
        let frame: serde_json::Value = serde_json::from_slice(&output).unwrap();
        let text = frame["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_else(|| panic!("{frame}"));
        return serde_json::from_str(text).unwrap_or_else(|_| panic!("{text}"));
    }
    let output = crate::harness::ext::run_wefton(&context.data_dir, &args);
    assert_eq!(
        output.status.code(),
        Some(i32::from(flags.contains(&"--strict"))),
        "{args:?} {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn selection_setup() -> (tempfile::TempDir, GlobalContext) {
    let (dir, context) = service_setup("selected-turns");
    seed_project(&context);
    seed_codex_agent(&context);
    let set = wefton_cli::compose::compose(&wefton::n01_service_factories(), &context, None)
        .unwrap_or_else(|err| panic!("{}", err.cause.message));
    let store = set
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    for (i, model) in [(1, "alpha"), (2, "beta")] {
        let message = format!("msg_f{i}");
        record_turn(
            &context,
            "codex-1",
            CODEX_RUNTIME,
            &message,
            1_798_529_400 + 60 * i,
        );
        let text = |v: &str| JsonValue::String(v.into());
        let n = |v| JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(v));
        let task = format!("task_{i}");
        store
            .insert(
                "host-run-records",
                &wefton_state_ports::store::InsertRecord {
                    id: format!("record-{i}"),
                    fields: [
                        ("projectId".into(), text(PROJECT)),
                        ("agentId".into(), text("codex-1")),
                        ("runtimeId".into(), text(CODEX_RUNTIME)),
                        ("kind".into(), text("native-rpc")),
                        ("action".into(), text("send_turn")),
                        ("turnId".into(), text(&format!("turn_{i}"))),
                        (
                            "requestMessageIds".into(),
                            JsonValue::Array(vec![text(&message)]),
                        ),
                        (
                            "taskIds".into(),
                            JsonValue::Array(vec![text(&task), text(&task)]),
                        ),
                        ("runId".into(), text(&format!("run_{i}"))),
                        ("at".into(), text(&format!("2026-12-29T07:3{i}:00.000Z"))),
                        ("tokensModel".into(), text(model)),
                        ("tokensIn".into(), n(100 * i)),
                        ("tokensOut".into(), n(20 * i)),
                        ("tokensTotal".into(), n(120 * i)),
                        ("tokensReasoning".into(), n(3 * i)),
                        ("tokensRequests".into(), n(i)),
                        ("tokensCacheRead".into(), n(10)),
                        ("tokensCacheWrite".into(), n(0)),
                    ]
                    .into(),
                },
            )
            .unwrap();
    }
    (dir, context)
}

#[test]
fn usage_report_selection_joins_before_filters_cli_and_stdio() {
    let (_dir, context) = selection_setup();
    for mcp in [false, true] {
        for (by, flag, value, task, total, score) in [
            ("model", "--model", "beta", "task_2", 240, "391.00"),
            ("task", "--task", "task_1", "task_1", 120, "191.00"),
            ("run", "--run", "run_2", "task_2", 240, "391.00"),
        ] {
            let report = selection_report(&context, &["--group-by", by, flag, value], mcp);
            assert_eq!(report["attempts"]["total"], 1, "{report}");
            assert_eq!(report["rows"].as_array().unwrap().len(), 1);
            assert_eq!(report["rows"][0]["group"], value);
            assert_eq!(report["rows"][0]["total_tokens"], total);
            assert_eq!(
                report["task_costs"],
                serde_json::json!([{"task":task,"turns":1,"result_cost":score}])
            );
        }
    }
    for flags in [
        &["--agent", "nobody"][..],
        &["--runtime", "missing"],
        &["--model", "other"],
        &["--run", "run_1", "--model", "beta"],
        &["--task", "task_1", "--run", "run_2"],
    ] {
        let report = selection_report(&context, flags, false);
        assert_eq!(report["attempts"]["total"], 0, "{report}");
        assert_eq!(report["rows"], serde_json::json!([]));
        assert!(report["task_costs"].is_null());
        assert_eq!(report["diagnostics"], serde_json::json!([]));
    }
    let strict = selection_report(&context, &["--strict", "--model", "beta"], false);
    assert_eq!(strict["rows"][0]["total_tokens"], 240);
    assert_eq!(strict["incomplete"], true);
    let stored = selection_report(
        &context,
        &[
            "--group-by",
            "task",
            "--from",
            "1798529520",
            "--to",
            "1798529580",
        ],
        false,
    );
    assert_eq!(stored["rows"][0]["group"], "task_2", "{stored}");
    assert_eq!(stored["rows"][0]["reasoning_tokens"], 6);
    assert_eq!(stored["details"][0]["reasoning_tokens"], 6);
    assert_eq!(stored["details"][0]["requests"], 2);
    assert_eq!(stored["task_costs"].as_array().unwrap().len(), 1);
}

#[test]
fn usage_report_shared_work_never_depends_on_task_order() {
    let (_dir, context) = selection_setup();
    let set = wefton_cli::compose::compose(&wefton::n01_service_factories(), &context, None)
        .unwrap_or_else(|err| panic!("{}", err.cause.message));
    let store = set
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    for ids in [["task_1", "task_2"], ["task_2", "task_1"]] {
        store
            .update("host-run-records", "record-1", None, &mut |row| {
                row.fields.insert(
                    "taskIds".into(),
                    JsonValue::Array(
                        ids.iter()
                            .map(|s| JsonValue::String(s.to_string()))
                            .collect(),
                    ),
                );
                Ok(None)
            })
            .unwrap();
        for mcp in [false, true] {
            let report = selection_report(&context, &["--group-by", "task"], mcp);
            assert_eq!(report["rows"][0]["group"], "shared_tasks", "{report}");
            assert_eq!(report["rows"][0]["total_tokens"], 120);
            assert_eq!(report["rows"][1]["total_tokens"], 240);
            assert_eq!(report["task_costs"].as_array().unwrap().len(), 1);
            let selected = selection_report(&context, &["--task", "task_1"], mcp);
            assert_eq!(selected["attempts"]["total"], 0, "{selected}");
            assert!(selected["task_costs"].is_null());
        }
    }
}

#[test]
fn usage_report_detail_pages_and_provider_basis_are_visible() {
    let (_dir, context) = selection_setup();
    let page = selection_report(
        &context,
        &["--limit", "1", "--cost-basis", "provider_reported"],
        false,
    );
    assert_eq!(page["attempts"]["total"], 2);
    assert_eq!(page["next_offset"], 1);
    assert_eq!(page["details"].as_array().unwrap().len(), 1);
    assert_eq!(page["details"][0]["run"], "run_1");
    assert_eq!(page["cost_basis"], "provider_reported");
    assert!(page["task_costs"].is_null());
    assert!(page["rows"][0]["cost_reported"].is_null());
    let past = selection_report(&context, &["--offset", "10", "--limit", "1"], false);
    assert_eq!(past["details"], serde_json::json!([]));
    assert!(past["next_offset"].is_null());
    assert_eq!(past["attempts"]["total"], 2);
    assert_eq!(past["task_costs"].as_array().unwrap().len(), 2);
    let text = crate::harness::ext::run_wefton(
        &context.data_dir,
        &[
            "usage",
            "report",
            "--project",
            PROJECT,
            "--actor",
            ACTOR,
            "--offset",
            "1",
            "--limit",
            "1",
            "--cost-basis",
            "provider_reported",
        ],
    );
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(
        text.contains("run_2")
            && !text.contains("run_1")
            && text.contains("provider_reported")
            && text.contains("明細"),
        "{text}"
    );
    for invalid in ["cli-estimate", "nonsense"] {
        let output = crate::harness::ext::run_wefton(
            &context.data_dir,
            &[
                "usage",
                "report",
                "--project",
                PROJECT,
                "--actor",
                ACTOR,
                "--cost-basis",
                invalid,
            ],
        );
        assert_eq!(output.status.code(), Some(2));
        let diagnostic = String::from_utf8(output.stderr).unwrap();
        assert!(
            diagnostic.contains("provider_reported") && diagnostic.contains("供應商"),
            "{diagnostic}"
        );
    }
}

#[test]
fn usage_status_saved_zone_host_override_and_health_read() {
    use crate::harness::ext::{run_command_timeout, wefton_command};
    let (_dir, context) = selection_setup();
    let run = |args: &[&str]| {
        let mut command = wefton_command();
        command
            .args(args)
            .args(["--project", PROJECT, "--actor", ACTOR, "--data-dir"])
            .arg(&context.data_dir)
            .env("TZ", "Asia/Taipei");
        run_command_timeout(&mut command, std::time::Duration::from_secs(20)).unwrap()
    };
    let ok = |args: &[&str]| {
        let out = run(args);
        assert!(out.status.success(), "{args:?} {out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    let status = ok(&["usage", "status"]);
    assert!(status.contains("+08:00"), "{status}");
    ok(&["settings", "set", "usage.display_zone", "+05:30"]);
    let saved = ok(&["usage", "status"]);
    assert!(
        saved.contains("+05:30") && saved.contains("用量狀態"),
        "{saved}"
    );
    let explicit = ok(&["usage", "status", "--zone", "-03:30"]);
    assert!(explicit.contains("-03:30"), "{explicit}");
    let json: serde_json::Value =
        serde_json::from_str(&ok(&["usage", "status", "--json"])).unwrap();
    assert!(json["checked_at"].as_str().unwrap().ends_with('Z'));
    for verb in [
        "tokens",
        "check",
        "limits",
        "calibrate",
        "pool-sources",
        "budget",
    ] {
        let output = run(&["usage", verb]);
        assert_eq!(output.status.code(), Some(2), "{verb}: {output:?}");
        let text = String::from_utf8(output.stderr).unwrap();
        assert!(
            text.contains("report") && text.contains("status") && text.contains("用法"),
            "{text}"
        );
    }
    let advice = wefton_usage::health::retry_command(PROJECT, ACTOR);
    let args: Vec<_> = advice.split_whitespace().skip(1).collect();
    let output = crate::harness::ext::run_wefton(&context.data_dir, &args);
    assert!(
        output.status.success(),
        "{advice} {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8(output.stdout)
            .unwrap()
            .contains("usage_status_ready")
    );
    // Invalid stored values should neither silently choose the host nor
    // prevent a person from overriding the setting for this invocation.
    let set = wefton_cli::compose::compose(&wefton::n01_service_factories(), &context, None)
        .unwrap_or_else(|err| panic!("{}", err.cause.message));
    set.state_inputs()
        .unwrap()
        .state
        .store()
        .update("projects", PROJECT, None, &mut |row| {
            let mut field = row.fields.get_mut("policy").unwrap();
            for key in ["limits", "usage", "display_zone"] {
                let JsonValue::Object(map) = field else {
                    panic!("missing {key}")
                };
                field = map.get_mut(key).unwrap();
            }
            *field = JsonValue::String("+25:00".into());
            Ok(None)
        })
        .unwrap();
    let invalid = run(&["usage", "status"]);
    assert_eq!(invalid.status.code(), Some(2), "{invalid:?}");
    assert!(
        String::from_utf8(invalid.stderr)
            .unwrap()
            .contains("固定偏移")
    );
    // JSON instants are always UTC, even when the saved text preference is invalid.
    let json: serde_json::Value =
        serde_json::from_str(&ok(&["usage", "status", "--json"])).unwrap();
    assert!(json["checked_at"].as_str().unwrap().ends_with('Z'));
    assert!(ok(&["usage", "status", "--zone", "UTC"]).contains(" UTC"));
}

#[test]
fn usage_report_reconciles_compaction_once_with_run_and_task_view() {
    use wefton_feature_ports::messages::MessageService;
    use wefton_usage::accounting::{
        ReceiptOpenRequest, ReceiptOutcome, ReceiptPurpose, open_receipt, receipt_store,
    };
    let (_dir, context) = selection_setup();
    let set = wefton_cli::compose::compose(&wefton::n01_service_factories(), &context, None)
        .unwrap_or_else(|err| panic!("{}", err.cause.message));
    let state = &set.state_inputs().unwrap().state;
    let store = state.project_store(PROJECT).unwrap();
    let text = |v: &str| JsonValue::String(v.into());
    store
        .insert(
            "tasks",
            &wefton_state_ports::store::InsertRecord {
                id: "task_1".into(),
                fields: [
                    ("projectId".into(), text(PROJECT)),
                    ("title".into(), text("one")),
                    ("state".into(), text("READY")),
                ]
                .into(),
            },
        )
        .unwrap();
    let source = receipt_store(state.clone());
    let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_798_529_460);
    let start = |id: &str, purpose| {
        open_receipt(
            &source,
            &ReceiptOpenRequest {
                project_id: PROJECT.into(),
                agent_id: "codex-1".into(),
                attempt_id: Some(id.into()),
                collector_instance_id: None,
                purpose,
                started_at: Some(at),
                task_id: Some("task_1".into()),
                run_id: Some("run_1".into()),
                request_id: Some("msg_f1".into()),
                runtime: Some(CODEX_RUNTIME.into()),
                host_id: None,
                session_id: None,
                turn_id: Some("turn_1".into()),
            },
            set.execution_inputs().unwrap().clock.as_ref(),
        )
        .unwrap()
    };
    let n = |v| JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(v));
    let observation = |key| {
        JsonValue::Object(
            [
                ("contract_id".into(), text("codex-thread-token-usage")),
                ("key".into(), text(key)),
                ("scope".into(), text("turn")),
                ("kind".into(), text("tokens")),
                ("completeness".into(), text("partial")),
                (
                    "counts".into(),
                    JsonValue::Object(
                        [
                            ("input".into(), n(8)),
                            ("output".into(), n(2)),
                            ("total".into(), n(10)),
                            ("cache_read".into(), n(0)),
                            ("requests".into(), n(1)),
                        ]
                        .into(),
                    ),
                ),
            ]
            .into(),
        )
    };
    let duplicate = start("another-view", ReceiptPurpose::Task);
    duplicate.observe(&observation("turn_1")).unwrap();
    duplicate.finish(ReceiptOutcome::Completed, at).unwrap();
    let report = || selection_report(&context, &["--task", "task_1"], false);
    assert_eq!(report()["rows"][0]["total_tokens"], 120);
    let writer = start("distinct-compaction", ReceiptPurpose::Compaction);
    let open = report();
    assert_eq!(open["attempts"]["open"], 1, "{open}");
    assert!(open["rows"][0]["total_tokens"].is_null());
    assert_eq!(open["task_costs"][0]["result_cost"], "not known");
    writer.observe(&observation("native-compaction")).unwrap();
    writer.finish(ReceiptOutcome::Success, at).unwrap();
    for _ in 0..2 {
        let read = report();
        assert_eq!(read["attempts"]["total"], 2, "{read}");
        assert_eq!(read["attempts"]["open"], 0);
        assert_eq!(read["attempts"]["partial"], 1);
        assert_eq!(read["rows"][0]["total_tokens"], 130);
        assert_eq!(read["task_costs"][0]["result_cost"], "209.00");
    }
    let show = crate::harness::ext::run_wefton(
        &context.data_dir,
        &[
            "task",
            "show",
            "task_1",
            "--actor",
            ACTOR,
            "--project",
            PROJECT,
            "--json",
        ],
    );
    let value: serde_json::Value = serde_json::from_slice(&show.stdout).unwrap();
    assert_eq!(value["result_cost"], "209.00", "{value}");
    let view = set.handles().get_task("task_1").unwrap();
    let JsonValue::Object(view) = view else {
        panic!("task view")
    };
    let JsonValue::Object(usage) = &view["token_usage"] else {
        panic!("token usage")
    };
    let JsonValue::Array(turns) = &usage["turns"] else {
        panic!("turns")
    };
    assert_eq!(turns.len(), 2, "{usage:?}");
    let failed = start("failed-compaction", ReceiptPurpose::Compaction);
    failed.finish(ReceiptOutcome::Failed, at).unwrap();
    let read = report();
    assert_eq!(read["attempts"]["unknown"], 1, "{read}");
    assert_eq!(read["incomplete"], true);
    assert_eq!(read["task_costs"][0]["result_cost"], "not known");
    assert!(read["rows"][0]["total_tokens"].is_null());
}

#[test]
fn usage_report_binds_missing_counters_only_to_the_exact_reservation() {
    let (_dir, context) = selection_setup();
    let set = wefton_cli::compose::compose(&wefton::n01_service_factories(), &context, None)
        .unwrap_or_else(|err| panic!("{}", err.cause.message));
    let store = set
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    let collection = "host-run-records";
    let original = store.get(collection, "record-1").unwrap().unwrap();
    for key in ["agentId", "runtimeId", "projectId", "requestMessageIds"] {
        let mut fields = original.fields.clone();
        let other = JsonValue::String("other".into());
        fields.insert(
            key.into(),
            if key == "requestMessageIds" {
                JsonValue::Array(vec![other])
            } else {
                other
            },
        );
        fields.insert("turnId".into(), JsonValue::String(format!("wrong-{key}")));
        store
            .insert(
                collection,
                &wefton_state_ports::store::InsertRecord {
                    id: format!("other-{key}"),
                    fields,
                },
            )
            .unwrap();
    }
    store
        .update(collection, "record-1", None, &mut |row| {
            for field in [
                "tokensIn",
                "tokensOut",
                "tokensTotal",
                "tokensCacheRead",
                "tokensCacheWrite",
                "tokensReasoning",
                "tokensRequests",
            ] {
                row.fields.remove(field);
            }
            Ok(None)
        })
        .unwrap();
    let report = selection_report(
        &context,
        &["--model", "alpha", "--task", "task_1", "--group-by", "run"],
        false,
    );
    assert_eq!(report["attempts"]["total"], 1, "{report}");
    assert_eq!(report["attempts"]["unknown"], 1);
    assert_eq!(report["rows"][0]["group"], "run_1");
    assert!(report["rows"][0]["total_tokens"].is_null());
    assert_eq!(report["task_costs"][0]["result_cost"], "not known");
    assert_eq!(report["incomplete"], true);
    let other = selection_report(&context, &["--agent", "other"], false);
    assert_eq!(other["attempts"]["total"], 0);
}

#[test]
fn usage_report_splits_mixed_models_and_preserves_provider_prices() {
    let (_dir, context) = selection_setup();
    let set = wefton_cli::compose::compose(&wefton::n01_service_factories(), &context, None)
        .unwrap_or_else(|err| panic!("{}", err.cause.message));
    let store = set
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    let line = |model: &str, price| {
        let n = |v| JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(v));
        JsonValue::Object(
            [
                (
                    "provider".into(),
                    JsonValue::String(format!("from-{model}")),
                ),
                ("model".into(), JsonValue::String(model.into())),
                ("requests".into(), n(1)),
                ("tokensIn".into(), n(45)),
                ("tokensCacheRead".into(), n(5)),
                ("tokensCacheWrite".into(), n(0)),
                ("tokensOut".into(), n(10)),
                ("cost".into(), n(price)),
            ]
            .into(),
        )
    };
    store
        .update("host-run-records", "record-1", None, &mut |row| {
            row.fields.insert(
                "tokensProviders".into(),
                JsonValue::Array(vec![line("a", 100_000_000), line("b", 250_000_000)]),
            );
            Ok(None)
        })
        .unwrap();
    let report = selection_report(
        &context,
        &[
            "--task",
            "task_1",
            "--model",
            "b",
            "--group-by",
            "provider",
            "--cost-basis",
            "provider_reported",
        ],
        false,
    );
    assert_eq!(report["attempts"]["total"], 1, "{report}");
    assert_eq!(report["rows"].as_array().unwrap().len(), 1);
    let row = &report["rows"][0];
    assert_eq!(row["group"], "from-b");
    assert_eq!(row["requests"], 1);
    assert_eq!(row["total_tokens"], 60);
    assert_eq!(row["cost_reported"], 0.25);
    assert_eq!(report["details"][0]["models"], serde_json::json!(["b"]));
    assert!(report["task_costs"].is_null());
    let weighted = selection_report(&context, &["--run", "run_1", "--model", "b"], false);
    assert_eq!(weighted["task_costs"][0]["result_cost"], "95.50");
    let both = selection_report(&context, &["--run", "run_1"], false);
    assert_eq!(both["attempts"]["total"], 1);
    assert_eq!(both["rows"][0]["cost_reported"], 0.35);
    assert_eq!(both["task_costs"][0]["result_cost"], "191.00");
}

#[test]
fn livefinde_f9_usage_status_says_shared_token_reason_once() {
    // Two pools whose turns carry no tokens: the reason sentence
    // appears once, later rows point back at it.
    const LEADER: &str = "agent_f9000000000000000000000000000001";
    let (_dir, context) = service_setup("livefinde-f9");
    seed_project(&context);
    seed_agent(&context, LEADER, CODEX_RUNTIME);
    seed_agent(&context, "muse-1", MUSE_RUNTIME);
    record_live_reading(&context, CODEX_RUNTIME);
    record_live_reading(&context, MUSE_RUNTIME);
    record_turn(
        &context,
        LEADER,
        CODEX_RUNTIME,
        "usage-f9-m1",
        1_767_225_600,
    );
    record_turn(
        &context,
        "muse-1",
        MUSE_RUNTIME,
        "usage-f9-m2",
        1_767_229_200,
    );
    // The lease holds the id. Request the zone-aware view by seat name.
    let set = wefton_cli::compose::compose(&wefton::n01_service_factories(), &context, None)
        .unwrap_or_else(|err| panic!("{}", err.cause.message));
    let state = set.state_inputs().unwrap().state.clone();
    state
        .project_store(PROJECT)
        .unwrap()
        .update("agents", LEADER, None, &mut |row| {
            row.fields
                .insert("name".into(), JsonValue::String("lead".into()));
            row.fields
                .insert("role".into(), JsonValue::String("leader".into()));
            Ok(None)
        })
        .unwrap();
    let ttl = std::time::Duration::from_secs(300);
    let leases = wefton_agents::lease_store::lease_store(state, ttl).unwrap();
    wefton_agents::lease_store::acquire_lease(
        &leases,
        PROJECT,
        LEADER,
        ACTOR,
        ttl,
        std::time::SystemTime::now(),
    )
    .unwrap();
    let output = crate::harness::ext::run_wefton(
        &context.data_dir,
        &[
            "usage",
            "status",
            "--project",
            PROJECT,
            "--actor",
            "agent:lead",
            "--zone",
            "+05:45",
        ],
    );
    assert!(output.status.success(), "{}", output.stderr_str());
    let text = String::from_utf8(output.stdout).expect("status output is UTF-8");
    assert!(text.contains("+05:45"), "{text}");
    assert!(
        text.contains(CODEX_RUNTIME) && text.contains(MUSE_RUNTIME),
        "two pool rows: {text}"
    );
    assert_eq!(
        text.matches("input_tokens=not known (reason: runtime_did_not_report_tokens)")
            .count(),
        1,
        "the full sentence appears once: {text}"
    );
    assert!(
        text.contains("not known (same reason as above)"),
        "later rows point back at it: {text}"
    );
    assert_eq!(
        text.matches("不知道（原因：runtime_did_not_report_tokens）")
            .count(),
        1,
        "the full Chinese sentence appears once: {text}"
    );
    assert_eq!(
        text.matches("runtime_did_not_report_tokens").count(),
        2,
        "the reason code itself is said once per language: {text}"
    );
}

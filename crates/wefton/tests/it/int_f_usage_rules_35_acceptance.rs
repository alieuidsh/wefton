//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use crate::harness::snapshot_dir::*;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};
use wefton_cli::cli_output::ExitCode;
use wefton_cli::compose::CompositionFailure;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_state_ports::store::{InsertRecord, StatePorts};

const PROJECT: &str = "project_0123456789abcdef0123456789abcdef";
const ACTOR: &str = "human:test";

struct Setup {
    _dir: tempfile::TempDir,
    before: Vec<(String, Vec<u8>)>,
}

fn setup(tag: &str) -> Setup {
    let dir = tempfile::Builder::new()
        .prefix("INT-F-USAGE-RULES-35 測試 ")
        .tempdir()
        .expect("acceptance temp dir");
    println!(
        "INT-F-USAGE-RULES-35 {tag} data_dir={}",
        dir.path().display()
    );
    std::fs::write(
        dir.path().join("sentinel-哨兵.txt"),
        format!("sentinel bytes {tag} 哨兵").as_bytes(),
    )
    .expect("sentinel bytes");
    let before = snapshot_dir(dir.path());
    assert!(
        !before.is_empty(),
        "the real data directory must hold the sentinel file to compare"
    );
    Setup { _dir: dir, before }
}

impl Setup {
    fn assert_unchanged(&self) {
        assert_eq!(
            snapshot_dir(self._dir.path()),
            self.before,
            "the refused entry must leave the real data directory unchanged"
        );
    }
}

fn context_for(dir: &std::path::Path, json: bool) -> GlobalContext {
    GlobalContext {
        data_dir: dir.to_path_buf(),
        data_source: "int-f-usage-rules-35".into(),
        actor: None,
        project: None,
        json_output: json,
        platform: "linux".into(),
    }
}

fn installed(
    argv: &[&str],
    context: GlobalContext,
) -> (Result<ExitCode, CompositionFailure>, Vec<u8>, Vec<u8>) {
    let argv: Vec<String> = argv.iter().map(|word| word.to_string()).collect();
    let handlers = wefton::n01_commands::handlers();
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let result = wefton_cli::compose::run_installed_command_with_handlers(
        &argv,
        context,
        wefton::n01_commands::sandbox,
        &handlers,
        &mut stdout,
        &mut stderr,
    );
    (result, stdout, stderr)
}

fn assert_project_not_found(
    result: &Result<ExitCode, CompositionFailure>,
    stdout: &[u8],
    stderr: &[u8],
) {
    // Usage status is implemented; an unseeded project refuses at
    // the production bindings lookup with NotFound (no view printed).
    let failure = match result {
        Err(failure) => failure,
        Ok(exit) => panic!("usage status must refuse, got outcome {exit:?}"),
    };
    assert_eq!(
        failure.cause.code,
        ErrorCode::NotFound,
        "unexpected code: {:?}",
        failure.cause
    );
    assert_eq!(
        failure.cause.details.get("id"),
        Some(&JsonValue::String(PROJECT.to_owned())),
        "unexpected detail: {:?}",
        failure.cause
    );
    assert!(stdout.is_empty(), "a refusal prints no view");
    assert!(
        stderr.is_empty(),
        "a refused entry writes no dispatcher text"
    );
}

fn status_argv<'a>(extra: &[&'a str]) -> Vec<&'a str> {
    let mut argv = vec!["usage", "status", "--project", PROJECT, "--actor", ACTOR];
    argv.extend(extra.iter().copied());
    argv
}

fn assert_usage_error(
    result: &Result<ExitCode, CompositionFailure>,
    stdout: &[u8],
    stderr: &[u8],
    english: &str,
    chinese: &str,
) {
    let exit = match result {
        Ok(exit) => exit,
        Err(failure) => panic!(
            "invalid input stays a dispatcher outcome: {}",
            failure.cause.message
        ),
    };
    assert_eq!(
        *exit,
        ExitCode::UsageError,
        "invalid input is a usage error"
    );
    assert!(stdout.is_empty(), "a usage error prints no view");
    let diagnostic = String::from_utf8(stderr.to_vec()).expect("the diagnostic is UTF-8");
    assert!(
        diagnostic.contains(english),
        "the diagnostic must name the fault in English: {diagnostic}"
    );
    assert!(
        diagnostic.contains(chinese),
        "the diagnostic must name the fault in zh-TW: {diagnostic}"
    );
}

#[test]
fn int_usage_status_notice_refusal() {
    let setup = setup("notice");
    let argv = status_argv(&[]);
    for _ in 0..2 {
        let (result, stdout, stderr) = installed(&argv, context_for(setup._dir.path(), false));
        assert_project_not_found(&result, &stdout, &stderr);
    }
}

#[test]
fn int_usage_status_zone_accepted() {
    // --zone no longer refuses. UTC and fixed offsets reach
    // the status path (an unseeded project still reports project_not_found),
    // while anything else is a precise usage_error naming the accepted forms.
    let setup = setup("zone");
    // Mars refuses before any service work, so the data directory is untouched.
    let argv = status_argv(&["--zone", "Mars"]);
    let (result, stdout, stderr) = installed(&argv, context_for(setup._dir.path(), false));
    assert_usage_error(
        &result,
        &stdout,
        &stderr,
        "use UTC or a fixed offset +HH:MM",
        "固定偏移",
    );
    setup.assert_unchanged();
    // UTC and fixed offsets reach the status path (project_not_found here).
    for extra in [&["--zone", "UTC"][..], &["--zone", "+08:00"][..]] {
        let argv = status_argv(extra);
        let (result, stdout, stderr) = installed(&argv, context_for(setup._dir.path(), false));
        assert_project_not_found(&result, &stdout, &stderr);
    }
}

#[test]
fn int_usage_status_zone_error_scrubs_supplied_value() {
    // A credential supplied accidentally as --zone must
    // not appear in the installed-entry diagnostic (PROJECT-RULES engineer 9).
    let setup = setup("zone-scrub");
    let marker = "SYNTHETIC-ZONE-MARKER-9e4b2a01c7d6";
    let argv = status_argv(&["--zone", marker]);
    let (result, stdout, stderr) = installed(&argv, context_for(setup._dir.path(), false));
    assert_usage_error(
        &result,
        &stdout,
        &stderr,
        "use UTC or a fixed offset +HH:MM",
        "固定偏移",
    );
    let diagnostic = String::from_utf8(stderr.to_vec()).expect("the diagnostic is UTF-8");
    assert!(
        !diagnostic.contains(marker),
        "the installed diagnostic must not echo the supplied zone: {diagnostic}"
    );
    setup.assert_unchanged();
}

#[test]
fn int_usage_status_json_refusal() {
    let setup = setup("json");
    let flagged = status_argv(&["--json"]);
    let (result, stdout, stderr) = installed(&flagged, context_for(setup._dir.path(), false));
    assert_project_not_found(&result, &stdout, &stderr);
    assert!(stdout.is_empty(), "JSON mode carries no successful payload");
    let plain = status_argv(&[]);
    let (result, stdout, stderr) = installed(&plain, context_for(setup._dir.path(), true));
    assert_project_not_found(&result, &stdout, &stderr);
    assert!(stdout.is_empty(), "JSON mode carries no successful payload");
    let zoned = status_argv(&["--zone", "Asia/Taipei", "--json"]);
    let (result, stdout, stderr) = installed(&zoned, context_for(setup._dir.path(), true));
    assert_usage_error(
        &result,
        &stdout,
        &stderr,
        "use UTC or a fixed offset +HH:MM",
        "固定偏移",
    );
    assert!(stdout.is_empty(), "JSON mode carries no successful payload");
}

#[test]
fn int_usage_status_invalid_input() {
    let setup = setup("invalid");
    let bare_zone = status_argv(&["--zone"]);
    let (result, stdout, stderr) = installed(&bare_zone, context_for(setup._dir.path(), false));
    assert_usage_error(
        &result,
        &stdout,
        &stderr,
        "flag needs a value",
        "旗標需要值",
    );
    let unknown = status_argv(&["--bogus"]);
    let (result, stdout, stderr) = installed(&unknown, context_for(setup._dir.path(), false));
    assert_usage_error(&result, &stdout, &stderr, "unknown flag", "未知旗標");
    setup.assert_unchanged();
}

#[test]
fn int_usage_status_missing_context_defaults() {
    // --project and --actor are optional. Without a project the
    // status names the missing context; without an actor it reads as the
    // operator and reaches the production lookup (project_not_found here).
    let setup = setup("defaults");
    let missing_project = ["usage", "status", "--actor", ACTOR];
    let (result, stdout, stderr) =
        installed(&missing_project, context_for(setup._dir.path(), false));
    let failure = match result {
        Err(failure) => failure,
        Ok(exit) => panic!("usage status without a project must refuse, got {exit:?}"),
    };
    assert_eq!(failure.cause.code, ErrorCode::InvalidInput);
    assert_eq!(
        failure.cause.details.get("reason"),
        Some(&JsonValue::String(
            "usage_project_context_unavailable".to_owned()
        )),
        "unexpected detail: {:?}",
        failure.cause
    );
    assert!(stdout.is_empty(), "a refusal prints no view");
    assert!(
        stderr.is_empty(),
        "a refused entry writes no dispatcher text"
    );
    let missing_actor = ["usage", "status", "--project", PROJECT];
    let (result, stdout, stderr) = installed(&missing_actor, context_for(setup._dir.path(), false));
    assert_project_not_found(&result, &stdout, &stderr);
}

// ---------- turns, tokens and --zone through the handler ----------

const CODEX_RUNTIME: &str = "openai.codex";

fn seed_n08_project(state: &Arc<dyn StatePorts>) {
    let mut fields = BTreeMap::new();
    fields.insert("name".to_string(), JsonValue::String("n08".into()));
    fields.insert(
        "createdAt".to_string(),
        JsonValue::String("2026-01-01T00:00:00.000Z".into()),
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
        .expect("seed project");
    let mut selection = BTreeMap::new();
    selection.insert("model".to_string(), JsonValue::String("route".into()));
    selection.insert("effort".to_string(), JsonValue::String("route".into()));
    let mut fields = BTreeMap::new();
    fields.insert("projectId".to_string(), JsonValue::String(PROJECT.into()));
    fields.insert("name".to_string(), JsonValue::String("codex-1".into()));
    fields.insert("role".to_string(), JsonValue::String("worker".into()));
    fields.insert(
        "runtimePluginId".to_string(),
        JsonValue::String(CODEX_RUNTIME.into()),
    );
    fields.insert("modelSelection".to_string(), JsonValue::Object(selection));
    fields.insert("status".to_string(), JsonValue::String("IDLE".into()));
    fields.insert(
        "createdAt".to_string(),
        JsonValue::String("2026-01-01T00:00:00.000Z".into()),
    );
    state
        .project_store(PROJECT)
        .expect("project store")
        .insert(
            "agents",
            &InsertRecord {
                id: "codex-1".into(),
                fields,
            },
        )
        .expect("seed agent");
}

fn record_two_codex_turns(
    state: &Arc<dyn StatePorts>,
    handles: &Arc<wefton_feature_ports::compose::ServiceHandles>,
) {
    // Two real ledger reservations on the production budget path.
    let ledger =
        wefton_usage::budget::budget_ledger(state.clone(), handles.clone(), handles.clone());
    let limits = wefton_usage::budget::budget_limits(&JsonValue::Object(BTreeMap::new()));
    for message in ["codex-m1", "codex-m2"] {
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

fn seeded_setup(tag: &str) -> tempfile::TempDir {
    let dir = tempfile::Builder::new()
        .prefix("INT-F-USAGE-RULES-35-N08 測試 ")
        .tempdir()
        .expect("acceptance temp dir");
    println!(
        "INT-F-USAGE-RULES-35-N08 {tag} data_dir={}",
        dir.path().display()
    );
    std::fs::write(
        dir.path().join("sandbox.json"),
        r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#,
    )
    .unwrap();
    let context = GlobalContext {
        data_dir: dir.path().to_path_buf(),
        data_source: "int-f-usage-rules-35".into(),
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
    wefton::n01_commands::imp::ensure_bootstrap_directories(&set, None)
        .unwrap_or_else(|error| panic!("production data-dir layout failed: {error:?}"));
    let state = set
        .state_inputs()
        .expect("production state inputs")
        .state
        .clone();
    seed_n08_project(&state);
    record_two_codex_turns(&state, &set.handles());
    dir
}

fn assert_status_success(
    result: &Result<ExitCode, CompositionFailure>,
    stdout: &[u8],
    stderr: &[u8],
) {
    match result {
        Ok(exit) => assert_eq!(*exit, ExitCode::Success, "usage status must succeed"),
        Err(failure) => panic!("usage status must succeed: {}", failure.cause.message),
    };
    assert!(
        stderr.is_empty(),
        "a successful status writes no diagnostics: {}",
        String::from_utf8_lossy(stderr)
    );
    assert!(!stdout.is_empty(), "a successful status prints a view");
}

#[test]
fn int_usage_status_shows_codex_turns_and_token_reasons() {
    // 2 recorded Codex turns show turns=2; every token
    // field is null with its per-field reason, in JSON and in bilingual text.
    let dir = seeded_setup("turns");
    let argv = status_argv(&["--json"]);
    let (result, stdout, stderr) = installed(&argv, context_for(dir.path(), true));
    assert_status_success(&result, &stdout, &stderr);
    let value: serde_json::Value = serde_json::from_slice(&stdout).expect("status JSON");
    let rows = value["rows"].as_array().expect("rows array");
    assert_eq!(rows.len(), 1, "one Codex binding gives one row: {value}");
    let row = rows
        .iter()
        .find(|row| row["runtime"] == CODEX_RUNTIME)
        .expect("a row for openai.codex");
    assert_eq!(
        row["turns"],
        serde_json::json!(2),
        "two recorded turns: {row}"
    );
    assert!(
        row.get("turns_reason").is_none(),
        "a readable ledger carries no turns_reason: {row}"
    );
    for field in ["input_tokens", "output_tokens", "total_tokens"] {
        assert!(
            row[field].is_null(),
            "{field} stays null until tokens are captured: {row}"
        );
        assert_eq!(
            row[format!("{field}_reason")],
            "wefton_does_not_capture_tokens_yet",
            "{field} names what is missing: {row}"
        );
    }
    let argv = status_argv(&[]);
    let (result, stdout, stderr) = installed(&argv, context_for(dir.path(), false));
    assert_status_success(&result, &stdout, &stderr);
    let text = String::from_utf8(stdout).expect("status text is UTF-8");
    assert!(text.contains(CODEX_RUNTIME), "{text}");
    assert!(text.contains("turns=2"), "{text}");
    assert!(text.contains("回合=2"), "{text}");
    assert!(
        text.contains("input_tokens=not known (reason: wefton_does_not_capture_tokens_yet)"),
        "{text}"
    );
    assert!(
        text.contains("輸入詞元=不知道（原因：wefton_does_not_capture_tokens_yet）"),
        "{text}"
    );
    assert!(
        text.contains("total_tokens=not known (same reason as above)"),
        "{text}"
    );
    assert!(text.contains("總詞元=不知道（原因同上）"), "{text}");
}

#[test]
fn int_usage_status_zones_succeed_without_store_writes() {
    // --zone UTC and --zone +08:00 succeed with correct
    // instants, --zone Mars names the accepted forms, and none of them touch
    // the store. A warm-up run settles one-time bootstrap artifacts first.
    let dir = seeded_setup("zones");
    let warm = status_argv(&["--json"]);
    let (result, stdout, stderr) = installed(&warm, context_for(dir.path(), true));
    assert_status_success(&result, &stdout, &stderr);
    let before = snapshot_dir(dir.path());
    let utc = status_argv(&["--zone", "UTC"]);
    let (result, stdout, stderr) = installed(&utc, context_for(dir.path(), false));
    assert_status_success(&result, &stdout, &stderr);
    let text = String::from_utf8(stdout).expect("UTC text is UTF-8");
    assert!(text.contains("2026-01-01 00:00 UTC"), "{text}");
    let zoned = status_argv(&["--zone", "+08:00"]);
    let (result, stdout, stderr) = installed(&zoned, context_for(dir.path(), false));
    assert_status_success(&result, &stdout, &stderr);
    let text = String::from_utf8(stdout).expect("+08:00 text is UTF-8");
    assert!(text.contains("2026-01-01 08:00 +08:00"), "{text}");
    let zoned_json = status_argv(&["--zone", "+08:00", "--json"]);
    let (result, stdout, stderr) = installed(&zoned_json, context_for(dir.path(), true));
    assert_status_success(&result, &stdout, &stderr);
    let json: serde_json::Value = serde_json::from_slice(&stdout).unwrap();
    assert!(
        json["checked_at"].as_str().unwrap().ends_with('Z'),
        "{json}"
    );
    assert!(!stdout.windows(6).any(|chunk| chunk == b"+08:00"));
    let mars = status_argv(&["--zone", "Mars"]);
    let (result, stdout, stderr) = installed(&mars, context_for(dir.path(), false));
    assert_usage_error(
        &result,
        &stdout,
        &stderr,
        "use UTC or a fixed offset +HH:MM",
        "固定偏移",
    );
    assert_eq!(
        snapshot_dir(dir.path()),
        before,
        "the zone commands must leave the store untouched"
    );
}

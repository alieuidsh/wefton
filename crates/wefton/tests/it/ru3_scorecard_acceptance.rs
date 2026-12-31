//! ACCEPTANCE:
//!
//! The scorecard reads the same host run turn records `usage status` reads.
//! Every test enters through the installed production handlers; the red
//! checks revert only the production call sites.
#![cfg(target_os = "linux")]
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{AuditedChange, InsertRecord, StatePorts, StorePort};
const PROJECT: &str = "project_9d3c2f1a4b5e6f708192a3b4c5d6e7f8";
const LEADER: &str = "agent_11111111111111111111111111111111";
const WORKER: &str = "agent_22222222222222222222222222222222";
const HUMAN: &str = "human:ru3";

fn words(items: &[&str]) -> Vec<String> {
    items.iter().map(|word| word.to_string()).collect()
}

fn version_handler(
    _: &[String],
    _: &GlobalContext,
    _out: &mut dyn std::io::Write,
) -> Result<wefton_cli::cli_output::ExitCode, wefton_foundation::core_error::WeftonError> {
    Ok(wefton_cli::cli_output::ExitCode::Success)
}

fn setup(tag: &str) -> (tempfile::TempDir, GlobalContext, Arc<dyn StatePorts>) {
    let dir = tempfile::Builder::new()
        .prefix("RU3-SCORECARD")
        .tempdir()
        .expect("acceptance temp dir");
    println!("RU3-SCORECARD {tag} data_dir={}", dir.path().display());
    std::fs::write(
        dir.path().join("sandbox.json"),
        r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#,
    )
    .unwrap();
    let context = GlobalContext {
        data_dir: dir.path().to_path_buf(),
        data_source: "ru3-scorecard".into(),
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
    let state = set
        .state_inputs()
        .expect("production state inputs")
        .state
        .clone();
    state
        .store()
        .get("projects", PROJECT)
        .expect("seed read")
        .is_none()
        .then(|| {
            let mut fields = BTreeMap::new();
            fields.insert("name".into(), JsonValue::String(format!("ru3-{PROJECT}")));
            fields.insert(
                "createdAt".into(),
                JsonValue::String("2026-01-01T00:00:00.000Z".into()),
            );
            let record = InsertRecord {
                id: PROJECT.into(),
                fields,
            };
            state
                .store()
                .insert("projects", &record)
                .expect("seed project insert");
        });
    wefton::n01_commands::imp::ensure_bootstrap_directories(&set, Some(PROJECT))
        .expect("project layout");
    // Keep the composed set alive to share the file store.
    let state = set
        .state_inputs()
        .expect("production state inputs")
        .state
        .clone();
    std::mem::forget(set);
    (dir, context, state)
}

fn seed_agent(store: &dyn StorePort, id: &str, role: &str) {
    let mut fields = BTreeMap::new();
    fields.insert("projectId".into(), JsonValue::String(PROJECT.into()));
    fields.insert("role".into(), JsonValue::String(role.into()));
    fields.insert("status".into(), JsonValue::String("IDLE".into()));
    fields.insert(
        "runtimePluginId".into(),
        JsonValue::String("openai.codex".into()),
    );
    fields.insert(
        "createdAt".into(),
        JsonValue::String("2026-01-01T00:00:00.000Z".into()),
    );
    fields.insert(
        "modelSelection".into(),
        JsonValue::Object(
            [
                ("model".into(), JsonValue::String("route".into())),
                ("effort".into(), JsonValue::String("route".into())),
            ]
            .into(),
        ),
    );
    let record = InsertRecord {
        id: id.into(),
        fields,
    };
    store.insert("agents", &record).expect("seed agent insert");
}

fn acquire_leader(state: &Arc<dyn StatePorts>) {
    use wefton_agents::leadership::{acquire_leadership, leadership};
    use wefton_agents::lease_store::lease_store;
    let ttl = Duration::from_secs(3600);
    let leadership = leadership(state.clone(), lease_store(state.clone(), ttl).unwrap());
    acquire_leadership(
        &leadership,
        PROJECT,
        LEADER,
        &format!("agent:{LEADER}"),
        ttl,
        SystemTime::now(),
    )
    .expect("leader acquire");
}

fn turn_result(reply: &str, duration_ms: u64) -> wefton_contracts::turn_contract::TurnResult {
    use wefton_contracts::turn_contract::{CleanupStatus, TurnResult, TurnStatus};
    TurnResult {
        failure_class: None,
        failure_detail: None,
        failure_retry_after_ms: None,
        quota_windows: Vec::new(),
        refusals: Vec::new(),
        ok: true,
        status: TurnStatus::Completed,
        reply: Some(reply.into()),
        reason: None,
        turn_id: "turn-x".into(),
        runtime_session_id: "runtime-1".into(),
        request_message_ids: vec!["m1".into()],
        addressed_message_ids: vec!["m1".into()],
        duration_ms,
        exit_code: Some(0),
        os_error_code: None,
        cleanup: CleanupStatus::VerifiedStopped,
        usage: None,
    }
}

fn run_ids(run: &str, session: &str, attempt: &str, runtime: &str) -> RunIds {
    RunIds {
        account_label: None,
        runtime_labels: Default::default(),
        project_id: PROJECT.into(),
        agent_id: WORKER.into(),
        run_id: run.into(),
        session_id: session.into(),
        attempt_id: attempt.into(),
        runtime_id: runtime.into(),
        model: None,
        effort: None,
        task_ids: Vec::new(),
    }
}

use wefton_sessions::session_command::host_run_record::{
    EventCounts, RecordedTurnUsage, RunIds, record_turn,
};

#[allow(clippy::too_many_arguments)]
fn record(
    store: &dyn StorePort,
    run: &str,
    session: &str,
    attempt: &str,
    runtime: &str,
    turn_id: &str,
    at: &str,
    duration_ms: u64,
    usage: Option<(u64, u64)>,
) {
    let report = usage.map(|(input, output)| RecordedTurnUsage {
        input_tokens: Some(input),
        output_tokens: Some(output),
        source: Some(runtime.into()),
        cache_read_tokens: None,
        cache_write_tokens: None,
        total_tokens: None,
        reasoning_tokens: None,
        requests: None,
        model: None,
        providers: Vec::new(),
    });
    record_report(
        store,
        run,
        session,
        attempt,
        runtime,
        turn_id,
        at,
        duration_ms,
        report,
    );
}

#[allow(clippy::too_many_arguments)]
fn record_report(
    store: &dyn StorePort,
    run: &str,
    session: &str,
    attempt: &str,
    runtime: &str,
    turn_id: &str,
    at: &str,
    duration_ms: u64,
    report: Option<RecordedTurnUsage>,
) {
    use wefton_sessions::session_command::host_run_record::TOKENS_REASON_NOT_REPORTED;
    let mut turn = turn_result("fixture reply", duration_ms);
    turn.turn_id = turn_id.into();
    let noted = report
        .as_ref()
        .is_some_and(|seen| seen.input_tokens.is_some() || seen.output_tokens.is_some());
    record_turn(
        store,
        &run_ids(run, session, attempt, runtime),
        at,
        turn_id,
        Ok(&turn),
        &EventCounts::default(),
        report.as_ref(),
    )
    .expect("record turn");
    // The recorder, not this fixture, owns the unknown reason: a turn with
    // no runtime usage keeps null counters with the explicit reason.
    let rows = store
        .list(
            wefton_sessions::session_command::host_run_record::COLLECTION,
            &|_| true,
        )
        .expect("list turn rows");
    let row = rows
        .iter()
        .find(|row| row.fields.get("turnId") == Some(&JsonValue::String(turn_id.into())))
        .expect("recorded turn row");
    if noted {
        assert_eq!(
            row.fields.get("tokensReason"),
            Some(&JsonValue::String("none".into())),
            "reported usage stores reason none"
        );
    } else {
        assert_eq!(
            row.fields.get("tokensReason"),
            Some(&JsonValue::String(TOKENS_REASON_NOT_REPORTED.into())),
            "unreported usage keeps the explicit unknown reason"
        );
    }
}

fn stamp(offset_secs: u64) -> String {
    let at = SystemTime::now()
        .checked_sub(Duration::from_secs(offset_secs))
        .unwrap();
    wefton_usage_rules::present::quota_utc_timestamp(at)
}

fn run_handler(argv: &[String], context: &GlobalContext) -> (String, String) {
    let handlers = wefton::n01_commands::handlers();
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    match wefton_cli::compose::run_installed_command_with_handlers(
        argv,
        context.clone(),
        version_handler,
        &handlers,
        &mut stdout,
        &mut stderr,
    ) {
        Ok(exit) => {
            assert_eq!(
                exit,
                wefton_cli::cli_output::ExitCode::Success,
                "handler must succeed: stdout={} stderr={}",
                String::from_utf8_lossy(&stdout),
                String::from_utf8_lossy(&stderr)
            );
            (
                String::from_utf8(stdout).expect("stdout is UTF-8"),
                String::from_utf8(stderr).expect("stderr is UTF-8"),
            )
        }
        Err(failure) => panic!(
            "handler must succeed: {} ({:?})",
            failure.cause.message, failure.cause.code
        ),
    }
}

fn parse_object(text: &str) -> serde_json::Value {
    let value: serde_json::Value = serde_json::from_str(text).unwrap_or_else(|error| {
        panic!("scorecard prints exactly one JSON object: {error}: {text}")
    });
    assert!(value.is_object(), "scorecard output is one object: {text}");
    assert!(
        text.ends_with('\n') && text.trim_end_matches('\n').lines().count() == 1,
        "scorecard output is exactly one line: {text:?}"
    );
    value
}

fn seed_three_turns(state: &Arc<dyn StatePorts>) {
    let store = state.project_store(PROJECT).expect("project store");
    // Hand-counted fixture: codex 38 s with usage, codex 22 s without,
    // copilot 10 s with usage. Totals: 3 turns, 70 s, in 1300, out 350.
    record(
        store,
        "run-1",
        "s1",
        "att1",
        "openai.codex",
        "turn-1",
        &stamp(3 * 3600),
        38_000,
        Some((1200, 300)),
    );
    record(
        store,
        "run-2",
        "s2",
        "att2",
        "openai.codex",
        "turn-2",
        &stamp(2 * 3600),
        22_000,
        None,
    );
    record(
        store,
        "run-3",
        "s3",
        "att3",
        "github.copilot",
        "turn-3",
        &stamp(3600),
        10_000,
        Some((100, 50)),
    );
}

include!("ru3_scorecard_acceptance/turns.rs");

fn seed_turns(store: &dyn StorePort, count: usize, row: impl Fn(usize) -> InsertRecord) {
    use wefton_usage::scorecard::TURN_COLLECTION;

    let changes: Vec<_> = (0..count)
        .map(|index| AuditedChange::Insert {
            collection: TURN_COLLECTION.into(),
            record: row(index),
        })
        .collect();
    store.commit_batch(&changes).expect("seed turn batch");
    let saved = store
        .list(TURN_COLLECTION, &|_| true)
        .expect("persisted turns");
    assert_eq!(saved.len(), count);
}

#[test]
fn ru3_scorecard_too_many_turns_fails_closed() {
    let (_dir, context, state) = setup("cap");
    seed_agent(state.project_store(PROJECT).unwrap(), LEADER, "leader");
    acquire_leader(&state);
    let store = state.project_store(PROJECT).expect("project store");
    let limit = wefton_usage::scorecard::MAX_TURN_ROWS;
    let at = stamp(60);
    let cap_row = |index: usize| {
        let mut fields = BTreeMap::new();
        fields.insert("projectId".into(), JsonValue::String(PROJECT.into()));
        fields.insert("kind".into(), JsonValue::String("native-rpc".into()));
        fields.insert("action".into(), JsonValue::String("send_turn".into()));
        fields.insert(
            "turnId".into(),
            JsonValue::String(format!("cap-turn-{index}")),
        );
        fields.insert("runtimeId".into(), JsonValue::String("openai.codex".into()));
        fields.insert("at".into(), JsonValue::String(at.clone()));
        fields.insert(
            "durationMs".into(),
            JsonValue::Number(JsonNumber::Unsigned(1_000)),
        );
        InsertRecord {
            id: format!("cap-{index:05}"),
            fields,
        }
    };
    seed_turns(store, limit, cap_row);
    // Exactly at the cap the scorecard still serves the full window.
    let argv = words(&["scorecard", "--project", PROJECT, "--actor", HUMAN]);
    let (stdout, _) = run_handler(&argv, &context);
    let score = parse_object(&stdout);
    assert_eq!(
        score["turns_total"],
        serde_json::json!(limit as u64),
        "the cap counts every matched turn row"
    );
    // One row past the cap fails closed with the stable reason and a
    // bilingual hint, never a truncated sum. The overflow row is two
    // hours old, so a narrow window drops it back under the cap.
    let mut overflow = cap_row(limit);
    overflow
        .fields
        .insert("at".into(), JsonValue::String(stamp(2 * 3600)));
    store
        .insert(wefton_usage::scorecard::TURN_COLLECTION, &overflow)
        .expect("overflow row insert");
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
        Ok(exit) => panic!("over-cap scorecard must fail, got {exit:?}"),
        Err(failure) => failure,
    };
    assert_eq!(failure.cause.code, ErrorCode::LimitExceeded);
    assert_eq!(
        failure.cause.details.get("reason"),
        Some(&JsonValue::String("too_many_turn_records".into()))
    );
    assert!(
        failure.cause.message.contains("narrow the window"),
        "english: {}",
        failure.cause.message
    );
    assert!(
        failure.cause.message.contains("縮小"),
        "zh-TW: {}",
        failure.cause.message
    );
    // The window the error names is a real escape hatch: the last
    // half hour holds only the fresh rows, back under the cap.
    let argv = words(&[
        "scorecard",
        "--project",
        PROJECT,
        "--actor",
        HUMAN,
        "--since",
        "30m",
    ]);
    let (stdout, _) = run_handler(&argv, &context);
    let score = parse_object(&stdout);
    assert_eq!(
        score["turns_total"],
        serde_json::json!(limit as u64),
        "a narrow window narrows below the cap"
    );
    let _ = _dir;
}

#[test]
fn ru3_scorecard_bounded_scan_stops_at_match_cap() {
    let (_dir, context, state) = setup("bounded-matches");
    seed_agent(state.project_store(PROJECT).unwrap(), LEADER, "leader");
    acquire_leader(&state);
    let store = state.project_store(PROJECT).expect("project store");
    let limit = wefton_usage::scorecard::MAX_TURN_ROWS;
    let scanned = wefton_usage::scorecard::MAX_TURN_SCANNED;
    assert!(
        scanned >= limit,
        "the scan budget covers the match budget: {scanned} < {limit}"
    );
    let at = stamp(60);
    let row = |index: usize| {
        let mut fields = BTreeMap::new();
        fields.insert("projectId".into(), JsonValue::String(PROJECT.into()));
        fields.insert("kind".into(), JsonValue::String("native-rpc".into()));
        fields.insert("action".into(), JsonValue::String("send_turn".into()));
        fields.insert(
            "turnId".into(),
            JsonValue::String(format!("bound-turn-{index}")),
        );
        fields.insert("runtimeId".into(), JsonValue::String("openai.codex".into()));
        fields.insert("at".into(), JsonValue::String(at.clone()));
        fields.insert(
            "durationMs".into(),
            JsonValue::Number(JsonNumber::Unsigned(1_000)),
        );
        InsertRecord {
            id: format!("bound-{index:05}"),
            fields,
        }
    };
    seed_turns(store, limit + 1, row);
    // One matching row past the cap: the installed handler fails closed,
    // and the scan decoded at most max_matches + 1 rows instead of the
    // whole collection.
    wefton_storage::st_store::reset_scan_decodes();
    let argv = words(&["scorecard", "--project", PROJECT, "--actor", HUMAN]);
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
        Ok(exit) => panic!("over-cap scorecard must fail, got {exit:?}"),
        Err(failure) => failure,
    };
    assert_eq!(failure.cause.code, ErrorCode::LimitExceeded);
    assert_eq!(
        failure.cause.details.get("reason"),
        Some(&JsonValue::String("too_many_turn_records".into()))
    );
    assert!(
        failure.cause.message.contains("narrow the window"),
        "english: {}",
        failure.cause.message
    );
    assert!(
        failure.cause.message.contains("縮小"),
        "zh-TW: {}",
        failure.cause.message
    );
    // The scan saw exactly max_matches + 1 matches: the match budget,
    // not the scan budget, stopped this read.
    assert_eq!(
        failure.cause.details.get("value"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(limit as u64 + 1)))
    );
    let decoded = wefton_storage::st_store::scan_decodes();
    // The turn scan decoded at most max_matches + 1 rows; the handler run
    // itself scans the global projects collection once (one seeded row).
    assert!(
        decoded <= limit + 1 + 1,
        "scan stops at max_matches + 1 decodes: {decoded}"
    );
    let _ = _dir;
}

#[test]
fn ru3_scorecard_bounded_scan_stops_at_scan_cap() {
    let (_dir, context, state) = setup("bounded-scanned");
    seed_agent(state.project_store(PROJECT).unwrap(), LEADER, "leader");
    acquire_leader(&state);
    let store = state.project_store(PROJECT).expect("project store");
    let scanned = wefton_usage::scorecard::MAX_TURN_SCANNED;
    let at = stamp(60);
    // Foreign rows share the turn collection but never match this
    // project's predicate, so the scan must walk past all of them.
    let mut changes = Vec::with_capacity(scanned + 4);
    for index in 0..=scanned {
        let mut fields = BTreeMap::new();
        fields.insert(
            "projectId".into(),
            JsonValue::String("project_ffffffffffffffffffffffffffffffff".into()),
        );
        fields.insert("kind".into(), JsonValue::String("native-rpc".into()));
        fields.insert("action".into(), JsonValue::String("send_turn".into()));
        fields.insert(
            "turnId".into(),
            JsonValue::String(format!("flood-turn-{index}")),
        );
        fields.insert("runtimeId".into(), JsonValue::String("openai.codex".into()));
        fields.insert("at".into(), JsonValue::String(at.clone()));
        fields.insert(
            "durationMs".into(),
            JsonValue::Number(JsonNumber::Unsigned(1_000)),
        );
        let record = InsertRecord {
            id: format!("flood-{index:05}"),
            fields,
        };
        changes.push(AuditedChange::Insert {
            collection: wefton_usage::scorecard::TURN_COLLECTION.into(),
            record,
        });
    }
    // Three matching rows sit past the flood: the bounded scan never
    // reaches them and fails closed instead of returning a partial sum.
    for index in 0..3 {
        let mut fields = BTreeMap::new();
        fields.insert("projectId".into(), JsonValue::String(PROJECT.into()));
        fields.insert("kind".into(), JsonValue::String("native-rpc".into()));
        fields.insert("action".into(), JsonValue::String("send_turn".into()));
        fields.insert(
            "turnId".into(),
            JsonValue::String(format!("tail-turn-{index}")),
        );
        fields.insert("runtimeId".into(), JsonValue::String("openai.codex".into()));
        fields.insert("at".into(), JsonValue::String(at.clone()));
        fields.insert(
            "durationMs".into(),
            JsonValue::Number(JsonNumber::Unsigned(1_000)),
        );
        let record = InsertRecord {
            id: format!("tail-{index}"),
            fields,
        };
        changes.push(AuditedChange::Insert {
            collection: wefton_usage::scorecard::TURN_COLLECTION.into(),
            record,
        });
    }
    store.commit_batch(&changes).expect("flood batch insert");
    wefton_storage::st_store::reset_scan_decodes();
    let argv = words(&["scorecard", "--project", PROJECT, "--actor", HUMAN]);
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
        Ok(exit) => panic!("over-scanned scorecard must fail, got {exit:?}"),
        Err(failure) => failure,
    };
    assert_eq!(failure.cause.code, ErrorCode::LimitExceeded);
    assert_eq!(
        failure.cause.details.get("reason"),
        Some(&JsonValue::String("too_many_turn_records".into()))
    );
    assert!(
        failure.cause.message.contains("narrow the window"),
        "english: {}",
        failure.cause.message
    );
    assert!(
        failure.cause.message.contains("縮小"),
        "zh-TW: {}",
        failure.cause.message
    );
    // The scan saw no matches: the scan budget, not the match budget,
    // stopped this read before the tail rows.
    assert_eq!(
        failure.cause.details.get("value"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(0)))
    );
    let decoded = wefton_storage::st_store::scan_decodes();
    // The turn scan walked the full scan budget and no further; the
    // handler run itself scans the global projects collection once
    // (one seeded row).
    assert!(
        decoded >= scanned && decoded <= scanned + 1,
        "scan walks exactly max_scanned decodes: {decoded}"
    );
    let _ = _dir;
}

#[test]
fn ru3_scorecard_usage_names_id_only() {
    let (_dir, context, state) = setup("usage-text");
    seed_agent(state.project_store(PROJECT).unwrap(), LEADER, "leader");
    acquire_leader(&state);
    // A stray positional word prints the command usage: it must offer
    // a project id only, never a name the store cannot resolve.
    let argv = words(&[
        "scorecard",
        "--project",
        PROJECT,
        "--actor",
        HUMAN,
        "stray-word",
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
        Ok(exit) => {
            assert_eq!(exit, wefton_cli::cli_output::ExitCode::UsageError);
            let err = String::from_utf8(stderr).expect("stderr is UTF-8");
            assert!(err.contains("--project <id>"), "id-only help: {err}");
            assert!(!err.contains("id|name"), "no name promise: {err}");
        }
        Err(failure) => panic!(
            "stray word must fail as UsageError, got {} ({:?})",
            failure.cause.message, failure.cause.code
        ),
    };
    let _ = _dir;
}

#[test]
fn ru3_scorecard_fixture_totals_and_windows() {
    let (_dir, context, state) = setup("fixture");
    seed_agent(state.project_store(PROJECT).unwrap(), LEADER, "leader");
    acquire_leader(&state);
    seed_three_turns(&state);
    let argv = words(&["scorecard", "--project", PROJECT, "--actor", HUMAN]);
    let (stdout, _) = run_handler(&argv, &context);
    let score = parse_object(&stdout);
    assert_eq!(
        score["project_id"],
        serde_json::Value::String(PROJECT.into())
    );
    assert_eq!(score["turns_total"], serde_json::json!(3));
    assert_eq!(score["wall_secs_total"], serde_json::json!(70));
    // The second codex turn carried no counters, so the project token
    // totals are unknown with the reason: the turns that did report
    // never stand in for the turn that did not.
    for field in ["tokens_in", "tokens_out"] {
        assert_eq!(
            score[field],
            serde_json::Value::String("unknown".into()),
            "{field} is unknown when any included turn lacks counters"
        );
        assert_eq!(
            score[format!("{field}_reason")],
            serde_json::Value::String("runtime_did_not_report_tokens".into()),
            "{field} names its reason"
        );
    }
    assert!(
        score.get("turns_total_reason").is_none(),
        "known fields carry no reason"
    );
    let runtimes = score["usage_by_runtime"].as_array().expect("runtime array");
    assert_eq!(runtimes.len(), 2);
    let codex = runtimes
        .iter()
        .find(|row| row["runtime"] == "openai.codex")
        .expect("codex row");
    assert_eq!(codex["turns"], serde_json::json!(2));
    assert_eq!(codex["wall_secs"], serde_json::json!(60));
    for field in ["tokens_in", "tokens_out"] {
        assert_eq!(
            codex[field],
            serde_json::Value::String("unknown".into()),
            "codex {field} is unknown when one of its turns lacks counters"
        );
        assert_eq!(
            codex[format!("{field}_reason")],
            serde_json::Value::String("runtime_did_not_report_tokens".into()),
            "codex {field} names its reason"
        );
    }
    let copilot = runtimes
        .iter()
        .find(|row| row["runtime"] == "github.copilot")
        .expect("copilot row");
    assert_eq!(copilot["turns"], serde_json::json!(1));
    assert_eq!(copilot["wall_secs"], serde_json::json!(10));
    assert_eq!(copilot["tokens_in"], serde_json::json!(100));
    assert_eq!(copilot["tokens_out"], serde_json::json!(50));

    // A 150-minute window drops the 3-hour-old codex turn: only the 22 s
    // codex turn (no usage) and the 1-hour-old copilot turn remain.
    let argv = words(&[
        "scorecard",
        "--project",
        PROJECT,
        "--actor",
        HUMAN,
        "--since",
        "150m",
    ]);
    let (stdout, _) = run_handler(&argv, &context);
    let score = parse_object(&stdout);
    assert_eq!(score["turns_total"], serde_json::json!(2));
    assert_eq!(score["wall_secs_total"], serde_json::json!(32));
    // The surviving codex turn reported no counters, so the window
    // totals stay unknown even though the copilot turn reported its.
    for field in ["tokens_in", "tokens_out"] {
        assert_eq!(
            score[field],
            serde_json::Value::String("unknown".into()),
            "window {field} is unknown when any included turn lacks counters"
        );
        assert_eq!(
            score[format!("{field}_reason")],
            serde_json::Value::String("runtime_did_not_report_tokens".into()),
            "window {field} names its reason"
        );
    }

    // A runtime filter narrows to one runtime; copilot alone in the last
    // half hour has no turns, so every field is unknown, never zero.
    let argv = words(&[
        "scorecard",
        "--project",
        PROJECT,
        "--actor",
        HUMAN,
        "--runtime",
        "github.copilot",
        "--since",
        "30m",
    ]);
    let (stdout, _) = run_handler(&argv, &context);
    let score = parse_object(&stdout);
    assert_eq!(
        score["turns_total"],
        serde_json::Value::String("unknown".into())
    );
    assert_eq!(
        score["turns_total_reason"],
        serde_json::Value::String("no_turns_recorded".into())
    );
    assert_eq!(
        score["wall_secs_total"],
        serde_json::Value::String("unknown".into())
    );
    assert_eq!(
        score["tokens_in"],
        serde_json::Value::String("unknown".into())
    );
    assert_eq!(
        score["tokens_out"],
        serde_json::Value::String("unknown".into())
    );
    assert_eq!(
        score["usage_by_runtime"],
        serde_json::Value::Array(Vec::new())
    );

    // A bad window is a bilingual usage error, not a guess.
    let argv = words(&[
        "scorecard",
        "--project",
        PROJECT,
        "--actor",
        HUMAN,
        "--since",
        "soon",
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
            assert!(err.contains("90m"), "english hint: {err}");
            assert!(err.contains("秒"), "zh-TW hint: {err}");
            assert!(err.contains("usage_error"), "stable reason: {err}");
        }
        Err(failure) => panic!(
            "bad --since must fail as UsageError, got {} ({:?})",
            failure.cause.message, failure.cause.code
        ),
    };
    let _ = _dir;
}

#[test]
fn ru3_scorecard_empty_store_is_unknown_everywhere() {
    let (_dir, context, state) = setup("empty");
    seed_agent(state.project_store(PROJECT).unwrap(), LEADER, "leader");
    acquire_leader(&state);
    let argv = words(&["scorecard", "--project", PROJECT, "--actor", HUMAN]);
    let (stdout, _) = run_handler(&argv, &context);
    let score = parse_object(&stdout);
    for field in ["turns_total", "wall_secs_total", "tokens_in", "tokens_out"] {
        assert_eq!(
            score[field],
            serde_json::Value::String("unknown".into()),
            "{field} is unknown on an empty store, never 0"
        );
        assert_eq!(
            score[format!("{field}_reason")],
            serde_json::Value::String("no_turns_recorded".into()),
            "{field} names its reason"
        );
    }
    assert_eq!(
        score["usage_by_runtime"],
        serde_json::Value::Array(Vec::new())
    );
    let _ = _dir;
}

#[test]
fn ru3_scorecard_worker_refused_leader_and_human_served() {
    let (_dir, context, state) = setup("auth");
    seed_agent(state.project_store(PROJECT).unwrap(), LEADER, "leader");
    seed_agent(state.project_store(PROJECT).unwrap(), WORKER, "worker");
    acquire_leader(&state);
    seed_three_turns(&state);
    let handlers = wefton::n01_commands::handlers();
    // A worker identity is refused with the stable WF-AGENT-AUTH-class code.
    for actor in [
        format!("agent:{WORKER}"),
        "agent:reviewer-x".into(),
        "agent:researcher-x".into(),
    ] {
        let argv = words(&["scorecard", "--project", PROJECT, "--actor", &actor]);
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
            Ok(exit) => panic!("worker scorecard must fail, got {exit:?}"),
            Err(failure) => failure,
        };
        assert_eq!(failure.cause.code, ErrorCode::Forbidden, "actor {actor}");
        assert_eq!(
            failure.cause.details.get("reason"),
            Some(&JsonValue::String("scorecard_actor_refused".into())),
            "actor {actor}"
        );
        assert!(
            failure.cause.message.contains("only the leader"),
            "english: {}",
            failure.cause.message
        );
        assert!(
            failure.cause.message.contains("領導者"),
            "zh-TW: {}",
            failure.cause.message
        );
    }
    // The leader and a human are served.
    for actor in [format!("agent:{LEADER}"), HUMAN.into()] {
        let argv = words(&["scorecard", "--project", PROJECT, "--actor", &actor]);
        let (stdout, _) = run_handler(&argv, &context);
        let score = parse_object(&stdout);
        assert_eq!(score["turns_total"], serde_json::json!(3), "actor {actor}");
    }
    let _ = _dir;
}

#[test]
fn ru3_scorecard_recorded_turn_end_reaches_status_and_scorecard() {
    let (_dir, context, state) = setup("turn-end");
    seed_agent(state.project_store(PROJECT).unwrap(), LEADER, "leader");
    acquire_leader(&state);
    // One Codex-style turn end with usage: 38 s wall time, 500 in / 100 out.
    let store = state.project_store(PROJECT).expect("project store");
    record(
        store,
        "run-9",
        "s9",
        "att9",
        "openai.codex",
        "turn-9",
        &stamp(38),
        38_000,
        Some((500, 100)),
    );
    // The scorecard totals the recorded turn end.
    let argv = words(&["scorecard", "--project", PROJECT, "--actor", HUMAN]);
    let (stdout, _) = run_handler(&argv, &context);
    let score = parse_object(&stdout);
    assert_eq!(score["turns_total"], serde_json::json!(1));
    assert_eq!(score["wall_secs_total"], serde_json::json!(38));
    assert_eq!(score["tokens_in"], serde_json::json!(500));
    assert_eq!(score["tokens_out"], serde_json::json!(100));
    // The same record reaches `usage status`: the codex row carries the
    // event's token counts and a wall time within a second of the event.
    let argv = words(&[
        "usage",
        "status",
        "--project",
        PROJECT,
        "--actor",
        HUMAN,
        "--json",
    ]);
    let (stdout, _) = run_handler(&argv, &context);
    let status: serde_json::Value = serde_json::from_str(&stdout).expect("status is JSON");
    let rows = status["rows"].as_array().expect("status rows");
    let row = rows
        .iter()
        .find(|row| row["runtime"] == "openai.codex")
        .expect("codex status row");
    assert_eq!(row["input_tokens"], serde_json::json!(500));
    assert_eq!(row["output_tokens"], serde_json::json!(100));
    assert_eq!(row["total_tokens"], serde_json::json!(600));
    let wall = row["wall_secs"].as_u64().expect("wall_secs number");
    assert!(
        (wall as i64 - 38).abs() <= 1,
        "wall time within 1 s of the event: {wall}"
    );

    // A Codex turn end reports no tokens (the app-server `turn/completed`
    // notification carries no usage): tokens stay unknown with the reason
    // naming the gap, never zero.
    record(
        store,
        "run-8",
        "s8",
        "att8",
        "openai.codex",
        "turn-8",
        &stamp(76),
        12_000,
        None,
    );
    let argv = words(&[
        "scorecard",
        "--project",
        PROJECT,
        "--actor",
        HUMAN,
        "--runtime",
        "openai.codex",
    ]);
    let (stdout, _) = run_handler(&argv, &context);
    let score = parse_object(&stdout);
    assert_eq!(score["turns_total"], serde_json::json!(2));
    assert_eq!(score["wall_secs_total"], serde_json::json!(50));
    // The second turn reported no counters, so the codex totals are
    // unknown with the reason: the first turn's counters never stand
    // in for the turn that reported none.
    for field in ["tokens_in", "tokens_out"] {
        assert_eq!(
            score[field],
            serde_json::Value::String("unknown".into()),
            "{field} is unknown when any included turn lacks counters"
        );
        assert_eq!(
            score[format!("{field}_reason")],
            serde_json::Value::String("runtime_did_not_report_tokens".into()),
            "{field} names its reason"
        );
    }
    let runtimes = score["usage_by_runtime"].as_array().expect("runtime array");
    assert_eq!(runtimes.len(), 1);
    for field in ["tokens_in", "tokens_out"] {
        assert_eq!(
            runtimes[0][field],
            serde_json::Value::String("unknown".into()),
            "codex {field} is unknown when one of its turns lacks counters"
        );
    }
    let _ = _dir;
}

#[test]
fn ru3_scorecard_no_usage_turn_is_unknown_with_reason() {
    let (_dir, context, state) = setup("no-usage");
    seed_agent(state.project_store(PROJECT).unwrap(), LEADER, "leader");
    acquire_leader(&state);
    let store = state.project_store(PROJECT).expect("project store");
    record(
        store,
        "run-7",
        "s7",
        "att7",
        "openai.codex",
        "turn-7",
        &stamp(60),
        12_000,
        None,
    );
    let argv = words(&["scorecard", "--project", PROJECT, "--actor", HUMAN]);
    let (stdout, _) = run_handler(&argv, &context);
    let score = parse_object(&stdout);
    assert_eq!(score["turns_total"], serde_json::json!(1));
    assert_eq!(score["wall_secs_total"], serde_json::json!(12));
    assert_eq!(
        score["tokens_in"],
        serde_json::Value::String("unknown".into())
    );
    assert_eq!(
        score["tokens_in_reason"],
        serde_json::Value::String("runtime_did_not_report_tokens".into())
    );
    assert_eq!(
        score["tokens_out"],
        serde_json::Value::String("unknown".into())
    );
    let argv = words(&[
        "usage",
        "status",
        "--project",
        PROJECT,
        "--actor",
        HUMAN,
        "--json",
    ]);
    let (stdout, _) = run_handler(&argv, &context);
    let status: serde_json::Value = serde_json::from_str(&stdout).expect("status is JSON");
    let row = status["rows"]
        .as_array()
        .expect("status rows")
        .iter()
        .find(|row| row["runtime"] == "openai.codex")
        .expect("codex status row")
        .clone();
    assert_eq!(row["input_tokens"], serde_json::Value::Null);
    assert_eq!(
        row["input_tokens_reason"],
        serde_json::Value::String("runtime_did_not_report_tokens".into())
    );
    assert_eq!(row["wall_secs"], serde_json::json!(12));
    let _ = _dir;
}

#[test]
fn ru3_scorecard_all_reported_turns_sum_exactly() {
    let (_dir, context, state) = setup("all-reported");
    seed_agent(state.project_store(PROJECT).unwrap(), LEADER, "leader");
    acquire_leader(&state);
    let store = state.project_store(PROJECT).expect("project store");
    // Hand-counted fixture where every turn reported both counters:
    // codex 38 s with 1200/300, codex 22 s with 400/150, copilot 10 s
    // with 100/50. Totals: 3 turns, 70 s, in 1700, out 500.
    record(
        store,
        "run-a1",
        "sa1",
        "atta1",
        "openai.codex",
        "turn-a1",
        &stamp(3 * 3600),
        38_000,
        Some((1200, 300)),
    );
    record(
        store,
        "run-a2",
        "sa2",
        "atta2",
        "openai.codex",
        "turn-a2",
        &stamp(2 * 3600),
        22_000,
        Some((400, 150)),
    );
    record(
        store,
        "run-a3",
        "sa3",
        "atta3",
        "github.copilot",
        "turn-a3",
        &stamp(3600),
        10_000,
        Some((100, 50)),
    );
    let argv = words(&["scorecard", "--project", PROJECT, "--actor", HUMAN]);
    let (stdout, _) = run_handler(&argv, &context);
    let score = parse_object(&stdout);
    assert_eq!(score["turns_total"], serde_json::json!(3));
    assert_eq!(score["wall_secs_total"], serde_json::json!(70));
    assert_eq!(score["tokens_in"], serde_json::json!(1700));
    assert_eq!(score["tokens_out"], serde_json::json!(500));
    for field in [
        "turns_total_reason",
        "tokens_in_reason",
        "tokens_out_reason",
    ] {
        assert!(
            score.get(field).is_none(),
            "known fields carry no reason: {field}"
        );
    }
    let runtimes = score["usage_by_runtime"].as_array().expect("runtime array");
    assert_eq!(runtimes.len(), 2);
    let codex = runtimes
        .iter()
        .find(|row| row["runtime"] == "openai.codex")
        .expect("codex row");
    assert_eq!(codex["turns"], serde_json::json!(2));
    assert_eq!(codex["wall_secs"], serde_json::json!(60));
    assert_eq!(codex["tokens_in"], serde_json::json!(1600));
    assert_eq!(codex["tokens_out"], serde_json::json!(450));
    let copilot = runtimes
        .iter()
        .find(|row| row["runtime"] == "github.copilot")
        .expect("copilot row");
    assert_eq!(copilot["turns"], serde_json::json!(1));
    assert_eq!(copilot["wall_secs"], serde_json::json!(10));
    assert_eq!(copilot["tokens_in"], serde_json::json!(100));
    assert_eq!(copilot["tokens_out"], serde_json::json!(50));
    let _ = _dir;
}

#[test]
fn ru3_scorecard_error_turn_leaves_wall_unknown() {
    let (_dir, context, state) = setup("error-wall");
    seed_agent(state.project_store(PROJECT).unwrap(), LEADER, "leader");
    acquire_leader(&state);
    let store = state.project_store(PROJECT).expect("project store");
    record(
        store,
        "run-e1",
        "se1",
        "ae1",
        "openai.codex",
        "turn-e1",
        &stamp(38),
        38_000,
        Some((500, 100)),
    );
    // An error outcome records `durationMs: null`: the wall total must
    // stay unknown with the reason instead of adding 0 for this turn.
    let failure = WeftonError {
        code: ErrorCode::IoError,
        message: "fixture transport failure".into(),
        details: BTreeMap::new(),
    };
    record_turn(
        store,
        &run_ids("run-e2", "se2", "ae2", "openai.codex"),
        &stamp(76),
        "turn-e2",
        Err(&failure),
        &EventCounts::default(),
        None,
    )
    .expect("record turn");
    let argv = words(&["scorecard", "--project", PROJECT, "--actor", HUMAN]);
    let (stdout, _) = run_handler(&argv, &context);
    let score = parse_object(&stdout);
    assert_eq!(score["turns_total"], serde_json::json!(2));
    assert_eq!(
        score["wall_secs_total"],
        serde_json::Value::String("unknown".into())
    );
    assert_eq!(
        score["wall_secs_total_reason"],
        serde_json::Value::String("turn_duration_not_known".into())
    );
    for field in ["tokens_in", "tokens_out"] {
        assert_eq!(
            score[field],
            serde_json::Value::String("unknown".into()),
            "{field} is unknown when the error turn lacks counters"
        );
    }
    let runtimes = score["usage_by_runtime"].as_array().expect("runtime array");
    assert_eq!(runtimes.len(), 1);
    assert_eq!(runtimes[0]["turns"], serde_json::json!(2));
    assert_eq!(
        runtimes[0]["wall_secs"],
        serde_json::Value::String("unknown".into())
    );
    assert_eq!(
        runtimes[0]["wall_secs_reason"],
        serde_json::Value::String("turn_duration_not_known".into())
    );
    // `usage status` reads the same record: its wall field is unknown
    // with the same reason, never the successful turn's 38 s alone.
    let argv = words(&[
        "usage",
        "status",
        "--project",
        PROJECT,
        "--actor",
        HUMAN,
        "--json",
    ]);
    let (stdout, _) = run_handler(&argv, &context);
    let status: serde_json::Value = serde_json::from_str(&stdout).expect("status is JSON");
    let row = status["rows"]
        .as_array()
        .expect("status rows")
        .iter()
        .find(|row| row["runtime"] == "openai.codex")
        .expect("codex status row")
        .clone();
    assert_eq!(
        row["wall_secs"],
        serde_json::Value::String("unknown".into())
    );
    assert_eq!(
        row["wall_secs_reason"],
        serde_json::Value::String("turn_duration_not_known".into())
    );
    let _ = _dir;
}

#[test]
fn ru3_scorecard_partial_counters_keep_missing_side_unknown() {
    let (_dir, context, state) = setup("partial");
    seed_agent(state.project_store(PROJECT).unwrap(), LEADER, "leader");
    acquire_leader(&state);
    let store = state.project_store(PROJECT).expect("project store");
    // The runtime reported only the input counter: the output side
    // stays unknown with the reason, never 0.
    record_report(
        store,
        "run-p1",
        "sp1",
        "ap1",
        "openai.codex",
        "turn-p1",
        &stamp(38),
        38_000,
        Some(RecordedTurnUsage {
            input_tokens: Some(500),
            output_tokens: None,
            source: Some("openai.codex".into()),
            cache_read_tokens: None,
            cache_write_tokens: None,
            total_tokens: None,
            reasoning_tokens: None,
            requests: None,
            model: None,
            providers: Vec::new(),
        }),
    );
    let argv = words(&["scorecard", "--project", PROJECT, "--actor", HUMAN]);
    let (stdout, _) = run_handler(&argv, &context);
    let score = parse_object(&stdout);
    assert_eq!(score["turns_total"], serde_json::json!(1));
    assert_eq!(score["wall_secs_total"], serde_json::json!(38));
    assert_eq!(score["tokens_in"], serde_json::json!(500));
    assert_eq!(
        score["tokens_out"],
        serde_json::Value::String("unknown".into())
    );
    assert_eq!(
        score["tokens_out_reason"],
        serde_json::Value::String("runtime_did_not_report_tokens".into())
    );
    let argv = words(&[
        "usage",
        "status",
        "--project",
        PROJECT,
        "--actor",
        HUMAN,
        "--json",
    ]);
    let (stdout, _) = run_handler(&argv, &context);
    let status: serde_json::Value = serde_json::from_str(&stdout).expect("status is JSON");
    let row = status["rows"]
        .as_array()
        .expect("status rows")
        .iter()
        .find(|row| row["runtime"] == "openai.codex")
        .expect("codex status row")
        .clone();
    assert_eq!(row["input_tokens"], serde_json::json!(500));
    assert_eq!(
        row["input_tokens_reason"],
        serde_json::Value::String("none".into())
    );
    assert_eq!(row["output_tokens"], serde_json::Value::Null);
    assert_eq!(
        row["output_tokens_reason"],
        serde_json::Value::String("runtime_did_not_report_tokens".into())
    );
    assert_eq!(row["total_tokens"], serde_json::Value::Null);
    let _ = _dir;
}

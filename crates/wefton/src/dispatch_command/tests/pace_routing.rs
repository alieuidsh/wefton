use super::*;
use crate::n01_commands::imp::agents_of;

fn save_usage_for(
    ctx: &GlobalContext,
    runtime: &str,
    window: &str,
    used_pct: f64,
    reset_in_secs: u64,
) {
    save_usage_windows(ctx, runtime, &[(window, used_pct, reset_in_secs)]);
}

fn save_usage_windows(ctx: &GlobalContext, runtime: &str, specs: &[(&str, f64, u64)]) {
    use std::time::{Duration, SystemTime};
    use wefton_contracts::usage_records::{
        MeasurementBasis, QuotaIdentity, ReadingCompleteness, ResetSemantics,
    };
    use wefton_usage_rules::read_parse::{NormalizedRead, NormalizedWindow};
    with_services(ctx, Some(TEST_PROJECT), |set, handles| {
        let bindings = agents_of(handles)?.bindings(TEST_PROJECT)?;
        let mut binding = bindings
            .into_iter()
            .find(|b| b.runtime_or_route_id == runtime)
            .expect("binding for runtime exists");
        // One source per runtime: the read-state key is (project, source),
        // so sharing "fixture" across runtimes would overwrite.
        let source = format!("fixture-{runtime}");
        binding.opaque_source_binding = source.clone();
        let now = SystemTime::now();
        let windows = specs
            .iter()
            .map(|(window, used_pct, reset_in_secs)| NormalizedWindow {
                quota: QuotaIdentity {
                    project_id: TEST_PROJECT.into(),
                    runtime_or_route_id: runtime.into(),
                    opaque_source_id: source.clone(),
                    pool: runtime.into(),
                    window: (*window).into(),
                    model_scope: None,
                },
                used_percent: Some(*used_pct),
                remaining_percent: Some(100.0 - used_pct),
                reset_at_utc: Some(now + Duration::from_secs(*reset_in_secs)),
                reset_semantics: ResetSemantics::Unknown,
                basis: MeasurementBasis::Measured,
            })
            .collect();
        let input = NormalizedRead {
            windows,
            completeness: ReadingCompleteness::Complete,
            missing: vec![],
            reason: None,
            stage: None,
        };
        wefton_usage::read_state::record_read(
            &wefton_usage::read_state::read_state(inputs_of(set)?.0.state.clone()),
            &binding,
            &input,
            now,
        )?;
        Ok(())
    })
    .unwrap();
}

/// Write the `usage` section of the project limits directly to the
/// stored project record, bypassing write-time validation so the
/// tests can also store sections a writer would refuse.
fn write_limits_usage(ctx: &GlobalContext, usage: JsonValue) {
    with_services(ctx, Some(TEST_PROJECT), |set, _| {
        inputs_of(set)?
            .0
            .state
            .store()
            .update("projects", TEST_PROJECT, None, &mut |row| {
                let policy = row
                    .fields
                    .entry("policy".into())
                    .or_insert_with(|| JsonValue::Object(std::collections::BTreeMap::new()));
                let JsonValue::Object(policy_map) = policy else {
                    panic!("project policy is an object")
                };
                let limits = policy_map
                    .entry("limits".into())
                    .or_insert_with(|| JsonValue::Object(std::collections::BTreeMap::new()));
                let JsonValue::Object(limits_map) = limits else {
                    panic!("project limits are an object")
                };
                limits_map.insert("usage".to_string(), usage.clone());
                Ok(Some(row.clone()))
            })?;
        Ok(())
    })
    .unwrap();
}

fn plan_result(ctx: &GlobalContext, extra: &[&str]) -> Result<Value, WeftonError> {
    let mut args = vec![
        "plan",
        "--project",
        TEST_PROJECT,
        "--actor",
        "human:test",
        "--goal",
        "goal: fix the add helper so it handles overflow\nacceptance: test\nconstraints: local\n",
        "--json",
    ];
    args.extend_from_slice(extra);
    run_dispatch(ctx, &args).map(|out| serde_json::from_str(&out).expect("plan prints JSON"))
}

/// Numeric pace from the English half of a routing reason
/// (`pace 15.00%/h, ...`).
fn reason_pace(reason: &str) -> f64 {
    reason
        .split("pace ")
        .nth(1)
        .and_then(|tail| tail.split("%/h").next())
        .and_then(|text| text.parse().ok())
        .unwrap_or_else(|| panic!("reason names a numeric pace: {reason}"))
}

fn project_with_two_working() -> (TestRoot, GlobalContext) {
    let (root, ctx) = project("pace");
    // Two working models, one per runtime, same cost tier, so pace
    // alone decides between them. T2 uses working+top; both working
    // rows rank ahead of the top opus row. The copilot row offers what
    // that launch takes. Both rows offer high, which T2 picks.
    with_services(&ctx, None, |set, _| {
        inputs_of(set)?
            .0
            .state
            .store()
            .update("model-policy", "policy", None, &mut |row| {
                let JsonValue::Array(catalog) = row.fields.get_mut("catalog").unwrap() else {
                    panic!()
                };
                assert_eq!(catalog.len(), 3);
                let JsonValue::Object(first) = &mut catalog[0] else {
                    panic!()
                };
                first.insert("model".into(), JsonValue::String("gemini-4-carbon".into()));
                first.insert(
                    "efforts".into(),
                    JsonValue::Array(vec![
                        JsonValue::String("low".into()),
                        JsonValue::String("high".into()),
                        JsonValue::String("xhigh".into()),
                    ]),
                );
                // The renamed row is a working model: its catalogue
                // label says so, so pace alone decides between the two.
                if let Some(JsonValue::Object(over)) = first.get_mut("tier_override") {
                    over.insert("tier".into(), JsonValue::String("working".into()));
                }
                Ok(Some(row.clone()))
            })?;
        Ok(())
    })
    .unwrap();
    // Second binding so routing_windows discovers the openai.codex pool.
    with_services(&ctx, None, |_set, handles| {
        agents_of(handles)?.spawn_agent(&wefton_feature_ports::agents::SpawnRequest {
            project_id: TEST_PROJECT.into(),
            role: "worker".into(),
            actor: "human:test".into(),
            runtime: Some("openai.codex".into()),
            parent: None,
            model: Some("gpt 6.2 sol".into()),
            effort: Some("low".into()),
            worktree: None,
            worktree_of: None,
            refs: Vec::new(),
            options: Vec::new(),
            no_create_worktree: true,
            purpose: None,
            name: Some("dispatch-test-pace-second".into()),
            task_class: None,
        })?;
        Ok(())
    })
    .unwrap();
    (root, ctx)
}

#[test]
fn pace_routing_live_catalog_prefers_urgent_pool() {
    let (_root, ctx) = project_with_two_working();
    // 70% used (30% left) in 2h needs 15%/h; 20% used (80% left) in 6
    // days needs ~0.56%/h. The urgent pool must win for a T2 task.
    save_usage_for(&ctx, "github.copilot", "weekly", 70.0, 2 * 3600);
    save_usage_for(&ctx, "openai.codex", "weekly", 20.0, 6 * 24 * 3600);
    let plan = plan_json_output(&ctx, &["--file", "src/lib.rs"]);
    assert_eq!(plan["tier"], "T2", "{plan}");
    assert_eq!(
        plan["worker"]["runtime"], "github.copilot",
        "urgent pool must win: {plan}"
    );
    assert_eq!(plan["worker"]["model"], "gemini-4-carbon");
    let reason = plan["worker"]["reason"].as_str().unwrap_or("");
    // Tolerance, not an exact string: the reset is stamped two hours
    // from a live clock, so a few elapsed seconds legitimately round
    // 15.00%/h up to 15.01%/h.
    assert!(
        (reason_pace(reason) - 15.0).abs() < 0.5
            && reason.contains("30.0% left")
            && reason.contains("use-it-or-lose-it"),
        "reason names the pace: {reason}"
    );
}

#[test]
fn pace_routing_live_catalog_unknown_reset_falls_back() {
    let (_root, ctx) = project_with_two_working();
    // No readings: both pools pace-unknown, reason states the fallback.
    // Old order decides the winner: load and quota tie, so the newer
    // model version (gpt 6.2 over gemini 4) wins.
    let plan = plan_json_output(&ctx, &["--file", "src/lib.rs"]);
    assert_eq!(
        plan["worker"]["runtime"], "openai.codex",
        "old order picks the winner: {plan}"
    );
    let reason = plan["worker"]["reason"].as_str().unwrap_or("");
    assert!(
        reason.contains("reset unknown (no usage reading saved)")
            && reason.contains("lowest-quota")
            && reason.contains("沒有已儲存的用量讀數"),
        "reason states the fallback and why: {reason}"
    );
}

#[test]
fn pace_routing_live_catalog_skips_exhausted_urgent_pool() {
    let (_root, ctx) = project_with_two_working();
    save_usage_for(&ctx, "github.copilot", "weekly", 100.0, 2 * 3600);
    save_usage_for(&ctx, "openai.codex", "weekly", 20.0, 6 * 24 * 3600);
    let plan = plan_json_output(&ctx, &["--file", "src/lib.rs"]);
    assert_eq!(
        plan["worker"]["runtime"], "openai.codex",
        "exhausted urgent pool must be skipped: {plan}"
    );
}

#[test]
fn default_tier_refuses_stale_and_held_plans_when_quota_runs_out() {
    let (_root, ctx) = project_with_two_working();
    let plan = plan_json_output(&ctx, &["--file", "src/lib.rs"]);
    assert_eq!(plan["tier"], "T2");
    assert_eq!(plan["status"], "routed", "{plan}");
    assert_eq!(plan["worker"]["runtime"], "openai.codex");
    // The original launch cannot switch to the other working seat.
    save_usage_for(&ctx, "openai.codex", "weekly", 100.0, 6 * 24 * 3600);
    assert_launch_refused(
        &ctx,
        plan["plan_id"].as_str().unwrap(),
        "dispatch_route_unavailable",
        Some("quota_exhausted"),
    );
    save_usage_for(&ctx, "github.copilot", "weekly", 100.0, 2 * 3600);
    let held = plan_json_output(&ctx, &["--file", "src/lib.rs"]);
    assert_eq!(held["tier"], "T2");
    assert_eq!(held["status"], "hold", "{held}");
    assert_launch_refused(
        &ctx,
        held["plan_id"].as_str().unwrap(),
        "dispatch_route_unavailable",
        None,
    );
}

#[test]
fn pace_routing_live_tightest_window_sets_pool_pace() {
    let (_root, ctx) = project_with_two_working();
    // One pool with 50% left in 100h (0.5%/h) and 50% left in 500h
    // (0.1%/h): like the pace line, routing must rank the pool by its
    // tightest window (0.1%/h), not its highest. Against a pool at
    // 0.2%/h the other pool must win.
    save_usage_windows(
        &ctx,
        "github.copilot",
        &[("daily", 50.0, 100 * 3600), ("weekly", 50.0, 500 * 3600)],
    );
    save_usage_for(&ctx, "openai.codex", "monthly", 71.2, 6 * 24 * 3600);
    let plan = plan_json_output(&ctx, &["--file", "src/lib.rs"]);
    assert_eq!(
        plan["worker"]["runtime"], "openai.codex",
        "tightest window must set the pace: {plan}"
    );
    let reason = plan["worker"]["reason"].as_str().unwrap_or("");
    assert!(
        reason.contains("(monthly)") && reason.contains("use-it-or-lose-it"),
        "reason names the winning window: {reason}"
    );
}

#[test]
fn pace_routing_live_mixed_known_unknown_ranks_known_by_pace() {
    let (_root, ctx) = project_with_two_working();
    // Only one pool has a reading: the known pool still ranks by its
    // own pace and wins, and the reason names it; the unknown pool
    // orders after it by load/quota.
    save_usage_for(&ctx, "github.copilot", "weekly", 70.0, 2 * 3600);
    let plan = plan_json_output(&ctx, &["--file", "src/lib.rs"]);
    assert_eq!(
        plan["worker"]["runtime"], "github.copilot",
        "known urgent pool beats unknown pool: {plan}"
    );
    let reason = plan["worker"]["reason"].as_str().unwrap_or("");
    assert!(
        (reason_pace(reason) - 15.0).abs() < 0.5 && reason.contains("use-it-or-lose-it"),
        "reason names the winning pace: {reason}"
    );
}

#[test]
fn pace_routing_live_invalid_limits_refuse_plan() {
    let (_root, ctx) = project_with_two_working();
    // The stored usage section is not an object, so the effective
    // limits cannot be read. The plan must fail loudly instead of
    // silently routing with a zero reserve.
    write_limits_usage(
        &ctx,
        JsonValue::Object(std::collections::BTreeMap::from([(
            "pacing".to_string(),
            JsonValue::String("not-an-object".to_string()),
        )])),
    );
    save_usage_for(&ctx, "github.copilot", "weekly", 90.0, 2 * 3600);
    save_usage_for(&ctx, "openai.codex", "weekly", 20.0, 6 * 24 * 3600);
    let error = plan_result(&ctx, &["--file", "src/lib.rs"]).expect_err("plan must refuse");
    assert!(
        error.message.contains("reserve floor"),
        "refusal names the reserve floor: {}",
        error.message
    );
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("usage_limits_read_failed".to_string())),
        "refusal carries the read-failure reason: {:?}",
        error.details
    );
}

#[test]
fn pace_routing_live_unparseable_settings_refuse_plan() {
    let (_root, ctx) = project_with_two_working();
    // HUSAGE unified the fallback daily cap ceiling across limits,
    // settings and admission: above MAX_FALLBACK_TURNS_PER_DAY the
    // section fails limits validation, and settings parsing refuses
    // it too. Either way the plan must fail loudly, not drop the reserve.
    use wefton_foundation::core_error::JsonNumber;
    use wefton_usage_rules::pacing_settings::MAX_FALLBACK_TURNS_PER_DAY;
    let over = JsonValue::Number(JsonNumber::Signed((MAX_FALLBACK_TURNS_PER_DAY + 1) as i64));
    let section = JsonValue::Object(std::collections::BTreeMap::from([(
        "fallback_turns_per_day".to_string(),
        over,
    )]));
    // Settings parsing still refuses the value on its own layer.
    assert!(wefton_usage_rules::pacing_settings::resolve_usage_settings(Some(&section)).is_err());
    write_limits_usage(&ctx, section);
    save_usage_for(&ctx, "github.copilot", "weekly", 90.0, 2 * 3600);
    save_usage_for(&ctx, "openai.codex", "weekly", 20.0, 6 * 24 * 3600);
    let error = plan_result(&ctx, &["--file", "src/lib.rs"]).expect_err("plan must refuse");
    assert!(
        error.message.contains("reserve floor"),
        "refusal names the reserve floor: {}",
        error.message
    );
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("usage_limits_read_failed".to_string())),
        "refusal carries the read-failure reason: {:?}",
        error.details
    );
}

#[test]
fn pace_routing_live_nonzero_reserve_holds_floored_pool() {
    let (_root, ctx) = project_with_two_working();
    // A configured 20% reserve with 10% left puts the pool at its
    // safe floor: it must lose to the pool with headroom.
    use wefton_foundation::core_error::JsonNumber;
    let mut reserves = std::collections::BTreeMap::new();
    reserves.insert(
        "github.copilot".to_string(),
        JsonValue::Number(JsonNumber::Signed(20)),
    );
    let mut pacing = std::collections::BTreeMap::new();
    pacing.insert(
        "reserve_percent_by_runtime".to_string(),
        JsonValue::Object(reserves),
    );
    let mut usage = std::collections::BTreeMap::new();
    usage.insert("pacing".to_string(), JsonValue::Object(pacing));
    write_limits_usage(&ctx, JsonValue::Object(usage));
    save_usage_for(&ctx, "github.copilot", "weekly", 90.0, 2 * 3600);
    save_usage_for(&ctx, "openai.codex", "weekly", 20.0, 6 * 24 * 3600);
    let plan = plan_json_output(&ctx, &["--file", "src/lib.rs"]);
    assert_eq!(
        plan["worker"]["runtime"], "openai.codex",
        "floored pool must be skipped: {plan}"
    );
}

#[test]
fn setlive_cost_scoring_changes_dispatch_tie_break() {
    let (_root, ctx) = project_with_two_working();
    let price = wefton_storage::st_state_files::parse_json_text(
        r#"{"input_per_mtok":0,"output_per_mtok":0,"currency":"USD","source":"fixture","fetched_at":"2026-01-01","verified":"free-route"}"#,
    )
    .unwrap();
    with_services(&ctx, None, |set, _| {
        inputs_of(set)?
            .0
            .state
            .store()
            .update("model-policy", "policy", None, &mut |row| {
                let Some(JsonValue::Array(catalog)) = row.fields.get_mut("catalog") else {
                    panic!("test catalog");
                };
                let JsonValue::Object(cheap) = &mut catalog[0] else {
                    panic!("test model")
                };
                cheap.insert("price".into(), price.clone());
                Ok(None)
            })?;
        Ok(())
    })
    .unwrap();
    let plan = || plan_json_output(&ctx, &["--file", "src/lib.rs"]);
    assert_eq!(plan()["worker"]["runtime"], "github.copilot");
    let args = [
        "project",
        "limits",
        "set",
        "tokensave.cost_scoring=disabled",
        "--project",
        TEST_PROJECT,
        "--actor",
        "human:test",
    ]
    .map(str::to_owned);
    crate::n01_commands::project_limits_command::limits(&args, &ctx, &mut Vec::new()).unwrap();
    assert_eq!(plan()["worker"]["runtime"], "openai.codex");
}

#[test]
fn quotaread_dispatch_skips_paced_pool_and_names_release() {
    let (_root, ctx) = project_with_two_working();
    write_limits_usage(
        &ctx,
        JsonValue::Object(
            [(
                "pacing".into(),
                JsonValue::Object([("enabled".into(), JsonValue::Bool(true))].into()),
            )]
            .into(),
        ),
    );
    save_usage_for(&ctx, "openai.codex", "five_hour", 75.0, 120);
    let plan = plan_json_output(&ctx, &["--file", "src/lib.rs"]);
    assert_eq!(plan["worker"]["runtime"], "github.copilot", "{plan}");

    save_usage_for(&ctx, "github.copilot", "weekly", 100.0, 3600);
    let plan = plan_json_output(&ctx, &["--file", "src/lib.rs"]);
    let output = plan.to_string();
    assert!(
        output.contains("five_hour") && output.contains("pacing waits until"),
        "{plan}"
    );
    assert!(
        output.contains("weekly") && output.contains("quota exhausted"),
        "{plan}"
    );
}

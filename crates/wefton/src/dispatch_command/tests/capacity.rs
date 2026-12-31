use super::*;
use crate::n01_commands::imp::agents_of;

// The quota readings and holds below target Copilot's light worker.
const COPILOT_PLAN: [&str; 4] = ["--tier", "T1", "--file", "lib.rs"];

#[test]
fn corrupt_capacity_observation_has_a_stable_reason() {
    let (root, ctx) = project("capacity-corrupt");
    std::fs::create_dir_all(root.join("dispatcher")).unwrap();
    std::fs::write(root.join("dispatcher/capacity-all.json"), b"{broken").unwrap();
    let error = run_dispatch(&ctx, &["telemetry", "--json"]).unwrap_err();
    assert_eq!(
        error.details["reason"],
        JsonValue::String("dispatch_capacity_corrupt".into())
    );
}
fn save_usage(ctx: &GlobalContext, windows: &[(&str, f64)], scope: Option<&str>, expired: bool) {
    use std::time::{Duration, SystemTime};
    use wefton_contracts::usage_records::{
        MeasurementBasis, QuotaIdentity, ReadingCompleteness, ResetSemantics,
    };
    use wefton_usage_rules::read_parse::{NormalizedRead, NormalizedWindow};
    with_services(ctx, Some(TEST_PROJECT), |set, handles| {
        let mut binding = agents_of(handles)?.bindings(TEST_PROJECT)?.remove(0);
        binding.opaque_source_binding = "fixture".into();
        let now = SystemTime::now();
        let input = NormalizedRead {
            windows: windows
                .iter()
                .map(|&(name, pct)| NormalizedWindow {
                    quota: QuotaIdentity {
                        project_id: TEST_PROJECT.into(),
                        runtime_or_route_id: "github.copilot".into(),
                        opaque_source_id: "fixture".into(),
                        pool: "github.copilot".into(),
                        window: name.into(),
                        model_scope: scope.map(str::to_owned),
                    },
                    used_percent: Some(pct),
                    remaining_percent: Some(100.0 - pct),
                    reset_at_utc: Some(if expired {
                        now - Duration::from_secs(1)
                    } else {
                        now + Duration::from_secs(3600)
                    }),
                    reset_semantics: ResetSemantics::Unknown,
                    basis: MeasurementBasis::Measured,
                })
                .collect(),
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

#[test]
fn pmg38_quota_windows_and_pmg38_alias_spawn() {
    let (_root, ctx) = project("quota");
    let plan = plan_json_output(&ctx, &COPILOT_PLAN);
    assert_eq!(plan["worker"]["runtime"], "github.copilot");
    let id = plan["plan_id"].as_str().unwrap();
    let worker = || plan_json_output(&ctx, &COPILOT_PLAN)["worker"]["runtime"].clone();
    for windows in [
        [("short", 100.), ("weekly", 20.)],
        [("weekly", 20.), ("short", 100.)],
    ] {
        save_usage(&ctx, &windows, None, false);
        assert_ne!(worker(), "github.copilot", "{windows:?}");
    }
    let error = launch_named(&ctx, id, "worker", "spent").unwrap_err();
    assert_eq!(
        error.details["cause"],
        JsonValue::String("quota_exhausted".into())
    );
    assert_eq!(rows(&ctx, "agents").len(), 1);
    assert!(rows(&ctx, "runs").is_empty());
    save_usage(&ctx, &[("short", 99.6)], None, false);
    assert_eq!(worker(), "github.copilot");
    save_usage(&ctx, &[("short", 100.)], None, true);
    assert_eq!(worker(), "github.copilot");
    alias_spawn(&ctx);
}

#[test]
fn pmg38_quota_scope() {
    use wefton_usage::{runtime_holds as holds, vendor_accounts as accounts};
    let (_root, ctx) = project("accounts");
    let worker = || plan_json_output(&ctx, &COPILOT_PLAN)["worker"]["runtime"].clone();
    save_usage(&ctx, &[("short", 100.)], Some("claude-opus-5-5"), false);
    assert_eq!(
        worker(),
        "github.copilot",
        "unrelated model is still eligible"
    );
    with_services(&ctx, None, |set, _| {
        let state = inputs_of(set)?.0;
        for label in ["one", "two"] {
            accounts::register(
                state.state.store(),
                &accounts::VendorAccount {
                    vendor: "github.copilot".into(),
                    label: label.into(),
                    login_ref: format!("fixture-{label}"),
                    order: 1,
                },
                &mut || Ok(()),
            )?;
        }
        Ok(())
    })
    .unwrap();
    for label in ["one", "two"] {
        with_services(&ctx, None, |set, _| {
            let hold = holds::RuntimeHold {
                key: holds::HoldKey::new(&format!("github.copilot#{label}"), "gemini-4-hydrogen")?,
                set_at: super::super::now_ms(),
                kind: holds::HoldKind::Quota { reset_at: None },
                notice_sent: false,
                reason: "test".into(),
            };
            holds::set(
                inputs_of(set)?.0.state.store(),
                hold,
                "human:test",
                &mut || Ok(()),
            )
        })
        .unwrap();
        assert_eq!(worker() == "github.copilot", label == "one");
    }
}

fn model_fixture(ctx: &GlobalContext, key: &str, value: JsonValue) {
    with_services(ctx, None, |set, _| {
        inputs_of(set)?
            .0
            .state
            .store()
            .update("model-policy", "policy", None, &mut |row| {
                let JsonValue::Array(catalog) = row.fields.get_mut("catalog").unwrap() else {
                    panic!()
                };
                catalog.truncate(1);
                let JsonValue::Object(entry) = &mut catalog[0] else {
                    panic!()
                };
                entry.insert(key.into(), value.clone());
                Ok(Some(row.clone()))
            })?;
        Ok(())
    })
    .unwrap();
}

fn alias_spawn(ctx: &GlobalContext) {
    // One function: the alias names a runtime whose launch serves
    // the row (the agy one-shot serves only its pin).
    model_fixture(ctx, "cli", JsonValue::String("codex".into()));
    // Only a light seat remains. Its high effort can still serve T2.
    let default = plan_json_output(ctx, &["--file", "src/lib.rs"]);
    assert_eq!(default["status"], "routed", "{default}");
    assert_eq!(default["tier"], "T2");
    assert_eq!(default["worker"]["model"], "gemini-4-hydrogen");
    assert_eq!(default["worker"]["effort"], "high");
    let plan = plan_json_output(ctx, &["--tier", "T1", "--file", "src/lib.rs"]);
    assert_eq!(plan["worker"]["runtime"], "openai.codex");
    let worker = launch_named(ctx, plan["plan_id"].as_str().unwrap(), "worker", "alias").unwrap();
    assert_eq!(worker["model"], "gemini-4-hydrogen");
    assert_eq!(worker["effort"], "low");
}

#[test]
fn stale_plan_refused_per_cause_zero_runs() {
    use wefton_usage::runtime_holds as holds;
    for cause in [
        "quota_exhausted",
        "runtime_unknown",
        "seat_blocked",
        "effort_gone",
    ] {
        let (root, ctx) = project(cause);
        let id = plan_id(&ctx, &COPILOT_PLAN);
        match cause {
            "quota_exhausted" => save_usage(&ctx, &[("weekly", 100.)], None, false),
            "runtime_unknown" => std::fs::write(
                root.join("runtimes/registry.json"),
                r#"{"version":1,"runtimes":[{"id":"openai.codex","state":"READY"}]}"#,
            )
            .unwrap(),
            "seat_blocked" => with_services(&ctx, None, |set, _| {
                holds::set(
                    inputs_of(set)?.0.state.store(),
                    holds::RuntimeHold {
                        key: holds::HoldKey::new("github.copilot", "gemini-4-hydrogen")?,
                        set_at: super::super::now_ms(),
                        kind: holds::HoldKind::Quota { reset_at: None },
                        notice_sent: false,
                        reason: "test".into(),
                    },
                    "human:test",
                    &mut || Ok(()),
                )
            })
            .map(drop)
            .unwrap(),
            _ => model_fixture(
                &ctx,
                "efforts",
                JsonValue::Array(vec![JsonValue::String("high".into())]),
            ),
        }
        assert_launch_refused(&ctx, &id, "dispatch_route_unavailable", Some(cause));
    }
}

#[test]
fn reservation_rechecked_when_second_top_seat_disappears() {
    let (root, ctx) = project("reserved");
    let set_spare = |spare: bool| {
        with_services(&ctx, None, |set, _| {
            inputs_of(set)?
                .0
                .state
                .store()
                .update("model-policy", "policy", None, &mut |row| {
                    let JsonValue::Array(catalog) = row.fields.get_mut("catalog").unwrap() else {
                        panic!()
                    };
                    let JsonValue::Object(last) = catalog.last_mut().unwrap() else {
                        panic!()
                    };
                    // One function: the surviving top row sorts
                    // ahead of opus (it did as the only worker
                    // candidate when opus was agy-bound).
                    last.insert("model".into(), JsonValue::String("gpt-9-astra".into()));
                    if let Some(JsonValue::Object(over)) = last.get_mut("tier_override") {
                        over.insert("tier".into(), JsonValue::String("top".into()));
                    }
                    if !spare {
                        // Only the surviving top row stays: no working
                        // or light row may serve the T2 instead.
                        catalog.drain(0..2);
                    }
                    Ok(Some(row.clone()))
                })?;
            Ok(())
        })
        .unwrap();
    };
    let args = ["--tier", "T2", "--file", "a", "--file", "b"];
    set_spare(true);
    let plan = plan_json_output(&ctx, &args);
    assert_eq!(plan["status"], "routed", "{plan}");
    set_spare(false);
    assert_launch_refused(
        &ctx,
        plan["plan_id"].as_str().unwrap(),
        "top_seat_reserved",
        None,
    );
    let held = plan_json_output(&ctx, &args);
    assert_eq!(held["status"], "hold");
    assert!(
        held["worker"]["reason"]
            .as_str()
            .unwrap()
            .contains("top_seat_reserved")
    );
    assert!(
        std::fs::read_to_string(root.join("audit.log"))
            .unwrap()
            .contains("dispatch.route.top_reserved")
    );
    assert_launch_refused(
        &ctx,
        held["plan_id"].as_str().unwrap(),
        "top_seat_reserved",
        None,
    );
}

#[test]
fn elapsed_overdue_never_idle() {
    let root = test_root("elapsed");
    let ctx = test_context(&root);
    let check = call(
        &ctx,
        &[
            "check",
            "--tier",
            "T1",
            "--elapsed-minutes",
            "1000",
            "--json",
        ],
    );
    assert_eq!(check["overdue"], true);
    assert!(check.get("capacity").is_none());
    let output = call(&ctx, &["telemetry", "--json"]);
    let capacity = &output["capacity"];
    assert_eq!(
        capacity["idle_capacity"],
        json!({"active":false,"since":null,"queued":0,"idle_seats":0})
    );
    assert_eq!(
        capacity["throughput"],
        json!({"active":false,"completions":0,"window_minutes":60,"minimum":1})
    );
    assert!(!root.join("audit.log").exists());
}

#[test]
fn idle_needs_queue_and_usable_seat() {
    let (root, ctx) = project("signals");
    let snapshot = || {
        call(
            &ctx,
            &[
                "telemetry",
                "--project",
                TEST_PROJECT,
                "--idle-minutes",
                "0",
                "--json",
            ],
        )["capacity"]["idle_capacity"]
            .clone()
    };
    let initial = rows(&ctx, "agents");
    assert_eq!(snapshot()["active"], false);
    plan_id(
        &ctx,
        &[
            "--tier",
            "T1",
            "--file",
            "held.rs",
            "--inflight-file",
            "held.rs",
        ],
    );
    assert_eq!(snapshot()["queued"], 0);
    plan_id(&ctx, &COPILOT_PLAN);
    let ready = snapshot();
    assert_eq!(ready["queued"], 1);
    assert_eq!(ready["idle_seats"], 1);
    assert_eq!(ready["active"], true);
    assert!(ready["since"].is_u64());
    assert_eq!(snapshot(), ready);
    assert_eq!(
        call(&ctx, &["telemetry", "--project", "other", "--json"])["capacity"]["idle_capacity"]["queued"],
        0
    );
    save_usage(&ctx, &[("weekly", 100.)], None, false);
    let empty = json!({"active":false,"since":null,"queued":0,"idle_seats":0});
    assert_eq!(snapshot(), empty);
    assert_eq!(snapshot(), empty);
    save_usage(&ctx, &[("weekly", 10.)], None, false);
    assert_eq!(snapshot()["active"], true);
    std::fs::write(
        root.join("runtimes/registry.json"),
        r#"{"version":1,"runtimes":[{"id":"openai.codex","state":"READY"}]}"#,
    )
    .unwrap();
    assert_eq!(snapshot(), empty);
    let audit = std::fs::read_to_string(root.join("audit.log")).unwrap();
    assert_eq!(audit.matches("dispatch.capacity.warn").count(), 2);
    assert_eq!(audit.matches("dispatch.capacity.clear").count(), 2);
    assert_eq!(rows(&ctx, "agents"), initial);
    assert!(rows(&ctx, "runs").is_empty());
}

#[test]
fn telemetry_persists_thresholds_and_clears_on_completion() {
    let (root, ctx) = project("window");
    plan_id(&ctx, &["--file", "lib.rs"]);
    let query = || {
        call(
            &ctx,
            &[
                "telemetry",
                "--idle-minutes",
                "1",
                "--throughput-window-minutes",
                "2",
                "--throughput-minimum",
                "1",
                "--json",
            ],
        )["capacity"]
            .clone()
    };
    let start = query();
    assert_eq!(start["idle_capacity"]["active"], false);
    assert_eq!(start["throughput"]["window_minutes"], 2);
    assert_eq!(start["throughput"]["active"], false);
    // Simulate observations two minutes apart, without sleeping.
    let path = root.join("dispatcher/capacity-all.json");
    let mut state: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let since = start["idle_capacity"]["since"].as_u64().unwrap() - 120_000;
    state["idle_since"] = since.into();
    state["queued_since"] = since.into();
    std::fs::write(&path, state.to_string()).unwrap();
    let active = query();
    assert_eq!(active["idle_capacity"]["active"], true);
    assert_eq!(active["throughput"]["active"], true);
    assert_eq!(query(), active);
    let text = run_dispatch(
        &ctx,
        &[
            "telemetry",
            "--idle-minutes",
            "1",
            "--throughput-window-minutes",
            "2",
        ],
    )
    .unwrap();
    assert!(
        text.contains("idle_capacity")
            && text.contains("閒置容量")
            && text.contains("throughput")
            && text.contains("產能偏低")
    );
    let mut attempt = super::journal::attempt(TEST_PROJECT, "success", "PASS");
    call(&ctx, &attempt);
    assert_eq!(query()["throughput"]["completions"], 0);
    let kind = attempt.iter().position(|s| *s == "--kind").unwrap() + 1;
    attempt[kind] = "worker";
    let receipt = call(&ctx, &attempt);
    assert!(receipt["recorded_at_ms"].is_u64());
    let journal = root.join("dispatcher/telemetry.jsonl");
    let before = std::fs::read(&journal).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(
            std::str::from_utf8(&before)
                .unwrap()
                .lines()
                .last()
                .unwrap()
        )
        .unwrap(),
        receipt
    );
    assert_eq!(call(&ctx, &attempt), receipt);
    assert_eq!(std::fs::read(journal).unwrap(), before);
    let cleared = query();
    assert_eq!(cleared["throughput"]["completions"], 1);
    assert_eq!(cleared["throughput"]["active"], false);
    assert_eq!(cleared["idle_capacity"]["active"], true);
    let audit = std::fs::read_to_string(root.join("audit.log")).unwrap();
    assert_eq!(audit.matches("dispatch.capacity.warn").count(), 2);
    assert_eq!(audit.matches("dispatch.capacity.clear").count(), 1);
    assert!(audit.contains("throughput"));
    for (flag, value) in [
        ("--throughput-minimum", "-1"),
        ("--throughput-window-minutes", "0"),
        ("--idle-minutes", "1.5"),
    ] {
        let error = run_dispatch(&ctx, &["telemetry", flag, value]).unwrap_err();
        assert!(
            error.details["reason"] == JsonValue::String("dispatch_capacity_threshold".into())
                && error.message.contains(" / ")
        );
    }
    assert_eq!(
        std::fs::read_to_string(root.join("audit.log")).unwrap(),
        audit
    );
}

#[test]
fn runtime_hold_excludes_an_otherwise_idle_route() {
    check_held_route(
        &COPILOT_PLAN,
        "T1",
        "github.copilot",
        "gemini-4-hydrogen",
        "low",
    );
}

#[test]
fn default_tier_hold_removes_idle_capacity_and_refuses_launch() {
    check_held_route(
        &["--file", "lib.rs"],
        "T2",
        "openai.codex",
        "gpt 6.2 sol",
        "high",
    );
}

fn check_held_route(args: &[&str], tier: &str, runtime: &str, model: &str, effort: &str) {
    use wefton_usage::runtime_holds as holds;
    let (_root, ctx) = project("capacity-hold");
    let plan = plan_json_output(&ctx, args);
    assert_eq!(plan["status"], "routed", "{plan}");
    assert_eq!(plan["tier"], tier);
    assert_eq!(plan["worker"]["runtime"], runtime);
    assert_eq!(plan["worker"]["model"], model);
    assert_eq!(plan["worker"]["effort"], effort);
    let telemetry = || call(&ctx, &["telemetry", "--idle-minutes", "0", "--json"]);
    assert_eq!(telemetry()["capacity"]["idle_capacity"]["active"], true);
    with_services(&ctx, None, |set, _| {
        holds::set(
            inputs_of(set)?.0.state.store(),
            holds::RuntimeHold {
                key: holds::HoldKey::new(runtime, model)?,
                set_at: super::super::now_ms(),
                kind: holds::HoldKind::Quota { reset_at: None },
                notice_sent: false,
                reason: "test".into(),
            },
            "human:test",
            &mut || Ok(()),
        )
    })
    .unwrap();
    let value = telemetry();
    assert_eq!(value["capacity"]["idle_capacity"]["active"], false);
    assert_eq!(value["capacity"]["idle_capacity"]["idle_seats"], 0);
    assert_launch_refused(
        &ctx,
        plan["plan_id"].as_str().unwrap(),
        "dispatch_route_unavailable",
        Some("seat_blocked"),
    );
}

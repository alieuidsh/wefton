//! ACCEPTANCE: Usage source verification, recorded windows and admission.

use super::*;
use wefton_feature_ports::agents::AgentService;
use wefton_feature_ports::usage_reading::UsageRead;
use wefton_usage::runtime_holds::{self, HoldKey, HoldKind, RuntimeHold};
use wefton_usage_rules::read_parse::{self, ParseOutcome};

const CODEX: &str = "openai.codex";

fn context(h: &PaceHarness) -> GlobalContext {
    GlobalContext {
        data_dir: h.dir.path().to_owned(),
        data_source: "wf-pace".into(),
        actor: Some(ACTOR.into()),
        project: Some(PROJECT.into()),
        json_output: true,
        platform: "linux".into(),
    }
}

#[test]
fn bare_usage_rejects_unsigned_source_before_read() {
    let h = PaceHarness::new("bare");
    let store = h
        .set
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    for id in [WORKER_2, WORKER] {
        store.delete("agents", id, None).unwrap();
    }
    let argv = [
        "usage",
        "--runtime",
        CODEX,
        "--actor",
        ACTOR,
        "--project",
        PROJECT,
        "--json",
    ]
    .map(String::from);
    // The unsigned source is refused before anything launches; the
    // runtime still answers, naming why it cannot be read.
    let mut out = Vec::new();
    let result = wefton::usage_command::run(&argv, &context(&h), &mut out);
    assert_eq!(h.invocation_count(), 0, "{result:?}");
    assert!(
        matches!(result, Ok(wefton_cli::cli_output::ExitCode::RuntimeFailure)),
        "a refused read keeps exit 1: {result:?}"
    );
    let value: serde_json::Value = serde_json::from_slice(&out).expect("usage prints JSON");
    let runtimes = value["runtimes"].as_array().expect("runtimes array");
    assert_eq!(runtimes.len(), 1, "{value}");
    assert_eq!(runtimes[0]["runtime"], CODEX);
    assert!(
        runtimes[0]["windows"]
            .as_array()
            .is_some_and(|windows| windows.is_empty()),
        "{value}"
    );
    let unreadable = runtimes[0]["unreadable"].as_str().expect("the cause");
    for needle in [CODEX, "reported by its turns", "wefton usage --project"] {
        assert!(unreadable.contains(needle), "{unreadable}");
    }
    assert!(
        store
            .list("usage-read-bindings", &|_| true)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn harness_transport_override_does_not_authorize_usage() {
    let h = PaceHarness::new("transport");
    let factories = wefton::n01_service_factories_with_harness_transports(
        crate::harness::ext::scripted_transports,
    );
    let set = wefton_cli::compose::compose(&factories, &context(&h), None)
        .unwrap_or_else(|e| panic!("{}", e.cause.message));
    set.handles().usage_status(PROJECT, ACTOR).unwrap();
    assert_eq!(h.invocation_count(), 0);
}

#[test]
fn library_query_without_verifier_cannot_launch() {
    use wefton_feature_ports::isolation::IsolationService;
    let h = PaceHarness::new("library");
    let services = h.set.handles();
    let state = &h.set.state_inputs().unwrap().state;
    let binding = services.bindings(PROJECT).unwrap().remove(0);
    let family = read_parse::select_family(&read_parse::source_families().unwrap(), CODEX).unwrap();
    let query = wefton_usage::read_query::read_query(
        services.clone(),
        h.set.execution_inputs().unwrap().backend.clone(),
        Arc::new(wefton_usage::read_state::read_state(state.clone())),
        Arc::new(wefton_usage::health::health_episodes(
            state.clone(),
            services.clone(),
        )),
    );
    let launch = services.launch_context(PROJECT).unwrap();
    let error = wefton_usage::read_query::run_scoped_query_with_timeout(
        &query,
        &launch,
        &binding,
        &family,
        Duration::from_secs(5),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(
        error.details["reason"],
        text("usage_scoped_launcher_unavailable")
    );
}

fn capture() -> &'static str {
    include_str!("../../../../../transports/tests/it/fixtures/rt24/muse_tool_turn_capture.jsonl")
        .lines()
        .find(|line| line.contains("\"kind\":\"run_usage\""))
        .unwrap()
}

fn check_capture(parsed: ParseOutcome) {
    let ParseOutcome::Windows(windows) = parsed else {
        panic!("missing captured allowance")
    };
    assert_eq!(windows.len(), 2);
    for (name, used, reset) in [
        ("short", 0.0, 1797380747000),
        ("weekly", 10.0, 1797811200000),
    ] {
        let row = windows.iter().find(|w| w.window == name).unwrap();
        assert_eq!(row.used_percent, used);
        assert_eq!(row.resets_at, UNIX_EPOCH + Duration::from_millis(reset));
    }
}

#[test]
fn recorded_muse_source_windows() {
    let family =
        read_parse::select_family(&read_parse::source_families().unwrap(), "meta.muse").unwrap();
    check_capture(read_parse::parse_source_output(&family, capture()));
}

#[test]
fn recorded_muse_turn_windows() {
    use wefton_contracts::turn_contract::{TurnEvent, TurnEventKind};
    use wefton_transports::framing::{ParsedFrame, parse_frame};
    let ParsedFrame::Message(detail) = parse_frame(capture()) else {
        panic!("capture")
    };
    let event = TurnEvent {
        turn_id: "turn".into(),
        runtime_session_id: "session".into(),
        request_message_ids: vec![],
        observed_at: UNIX_EPOCH,
        event: TurnEventKind::Progress { detail },
    };
    check_capture(wefton_usage::quota_events::parse("meta.muse", &event).expect("turn sample"));
}

#[test]
fn delayed_event_cannot_replace_newer_shared_read() {
    let h = PaceHarness::new("ordering");
    let services = h.set.handles();
    let state = &h.set.state_inputs().unwrap().state;
    let binding = services.bindings(PROJECT).unwrap().remove(0);
    let reads = wefton_usage::read_state::read_state(state.clone());
    let now = SystemTime::now();
    let family = read_parse::select_family(&read_parse::source_families().unwrap(), CODEX).unwrap();
    let parsed = read_parse::parse_source_output(
        &family,
        r#"{"id":2,"result":{"rateLimits":{"primary":{"usedPercent":5,"windowDurationMins":10080,"resetsAt":1900000000}}}}"#,
    );
    let save = |at| {
        wefton_usage::quota_events::save(
            state.clone(),
            services.as_ref(),
            PROJECT,
            WORKER,
            CODEX,
            &parsed,
            at,
        )
        .unwrap()
    };
    save(now - Duration::from_secs(30));
    assert_eq!(
        reads.snapshot(&binding).unwrap().readings[0].used_percent,
        Some(5.0)
    );
    h.write_usage_source("healthy", 85.0, 7200);
    status(&h);
    let before = reads.snapshot(&binding).unwrap();
    assert_eq!(before.readings[0].used_percent, Some(85.0));
    save(now - Duration::from_secs(10));
    let after = reads.snapshot(&binding).unwrap();
    assert_eq!(after.health, before.health);
    assert_eq!(after.readings, before.readings);
}

fn set_hold(h: &PaceHarness, runtime: &str, group: &str, kind: HoldKind) {
    let store = h.set.state_inputs().unwrap().state.store();
    runtime_holds::set(
        store,
        RuntimeHold {
            key: HoldKey::new(runtime, group).unwrap(),
            set_at: h.base_epoch_secs as u64 * 1000 - 1,
            reason: "held".into(),
            kind,
            notice_sent: false,
        },
        "system",
        &mut || Ok(()),
    )
    .unwrap();
}

#[test]
fn reserve_survives_positive_read_until_above_boundary() {
    let h = PaceHarness::new("reserve");
    let reserve = JsonValue::Object([(CODEX.into(), num(50))].into());
    let pacing = JsonValue::Object([("reserve_percent_by_runtime".into(), reserve)].into());
    h.set_usage_policy(JsonValue::Object([("pacing".into(), pacing)].into()));
    set_hold(&h, CODEX, "default", HoldKind::Quota { reset_at: None });
    let store = h.set.state_inputs().unwrap().state.store();
    for (used, held) in [(55.0, true), (50.0, true), (49.0, false)] {
        h.write_usage_source("healthy", used, 7200);
        let s = status(&h);
        assert_eq!(row(&s, CODEX, "weekly")["used_percent"], used);
        assert_eq!(
            !runtime_holds::peek_all(store, 0).unwrap().is_empty(),
            held,
            "used {used}"
        );
    }
}

#[test]
fn seat_preview_checks_the_ledger_with_multiple_vendor_accounts() {
    use wefton_feature_ports::sessions::SeatStartStatus;
    use wefton_usage::vendor_accounts::{self, VendorAccount};
    let h = PaceHarness::new("seat-ledger");
    let store = h.set.state_inputs().unwrap().state.store();
    for (order, label) in [(1, "first"), (2, "second")] {
        vendor_accounts::register(
            store,
            &VendorAccount {
                vendor: CODEX.into(),
                label: label.into(),
                login_ref: "fixture".into(),
                order,
            },
            &mut || Ok(()),
        )
        .unwrap();
    }
    seed_window(&h, CODEX, "weekly", 100.0, 1);
    let reads = h.invocation_count();
    let seat = h.set.handles().check_seat_start(PROJECT, WORKER).unwrap();
    assert!(
        matches!(&seat, SeatStartStatus::Cannot { code, ends_at: Some(_), .. } if code == "turn_quota_held"),
        "{seat:?}"
    );
    assert_eq!(h.invocation_count(), reads);
    assert!(h.reservations().is_empty());
    assert!(runtime_holds::peek_all(store, 0).unwrap().is_empty());
    assert!(
        store
            .list_page("runtime-failover-selection", "", 1)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn fallback_matches_vendor_account_pool() {
    use wefton_usage::vendor_accounts::{self, VendorAccount};
    let h = PaceHarness::new("account");
    let runtime = "google.agy";
    register(&h, runtime, "exit 1");
    vendor_accounts::register(
        h.set.state_inputs().unwrap().state.store(),
        &VendorAccount {
            vendor: runtime.into(),
            label: "second".into(),
            login_ref: "fixture".into(),
            order: 1,
        },
        &mut || Ok(()),
    )
    .unwrap();
    h.set_usage_policy(JsonValue::Object(
        [("fallbackTurnsPerDay".into(), num(2))].into(),
    ));
    let s = status(&h);
    let r = row(&s, runtime, "weekly");
    assert_eq!(r["mode"], "fallback");
    assert_eq!(
        r["pool"],
        vendor_accounts::account_pool(runtime, "second").unwrap()
    );
    assert_eq!(r["pool_id"], r["pool"]);
}

#[test]
fn status_prefers_quota_to_rate_and_orders_groups() {
    // The groups name models of the gemini pool, so all three holds
    // cover its rows and the preference decides, whatever the order.
    for groups in [
        ["Gemini Neon", "Gemini Carbon", "Gemini Helium"],
        ["Gemini Helium", "Gemini Carbon", "Gemini Neon"],
    ] {
        let h = PaceHarness::new("order");
        let runtime = "google.agy";
        register(&h, runtime, "exit 1");
        for group in groups {
            set_hold(
                &h,
                runtime,
                group,
                if group == "Gemini Neon" {
                    HoldKind::Rate {
                        attempt: 1,
                        next_eligible: u64::MAX / 2,
                        retry_after: None,
                    }
                } else {
                    HoldKind::Quota { reset_at: None }
                },
            );
        }
        let s = status(&h);
        let r = pool_row(&s, runtime, "weekly", "gemini");
        assert_eq!(r["hold_reason"], "runtime_quota_held");
        assert_eq!(r["quota_group"], "Gemini Carbon");
    }
}

fn seed_window(h: &PaceHarness, runtime: &str, window: &str, used: f64, age: u64) {
    let binding = h
        .set
        .handles()
        .bindings(PROJECT)
        .unwrap()
        .into_iter()
        .find(|b| b.agent_id.as_deref() == Some(WORKER))
        .unwrap();
    assert_eq!(binding.runtime_or_route_id, runtime);
    let now = SystemTime::now();
    let outcome = ParseOutcome::Windows(vec![read_parse::ParsedWindow {
        runtime: runtime.into(),
        pool: "default".into(),
        window: window.into(),
        used_percent: used,
        remaining_percent: 100.0 - used,
        resets_at: now + Duration::from_secs(7200),
        limited: None,
        experimental: false,
        model_scope: None,
    }]);
    let mut read = read_parse::normalize_read(&binding, &[window.to_owned()], &outcome);
    if runtime == CODEX && window == "weekly" && age == 1 {
        // The omitted-window fixture needs a partial answer. A complete
        // query explicitly retires the earlier five-hour window.
        read.completeness = wefton_contracts::usage_records::ReadingCompleteness::Partial;
        read.missing.push("five_hour".into());
    }
    let state = h.set.state_inputs().unwrap().state.clone();
    wefton_usage::read_state::record_read(
        &wefton_usage::read_state::read_state(state),
        &binding,
        &read,
        now - Duration::from_secs(age),
    )
    .unwrap();
}

fn grok_fixture(age: u64) -> PaceHarness {
    let h = PaceHarness::new("nondefault");
    register(
        &h,
        "xai.grok",
        r#"echo '{"payAsYouGo":{"mode":"none","usedCents":0},"plan":"fixture","status":"ok","period":"weekly","usedPercent":2,"resetsAt":"2099-01-01T00:00:00.000Z"}'"#,
    );
    h.set
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap()
        .update("agents", WORKER, None, &mut |row| {
            row.fields
                .insert("runtimePluginId".into(), text("xai.grok"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    seed_window(&h, "xai.grok", "weekly", 100.0, age);
    h
}

#[test]
fn stale_exhaustion_outside_default_pools_refreshes() {
    let h = grok_fixture(3700);
    let held = h
        .set
        .handles()
        .quota_before_turn(
            PROJECT,
            ACTOR,
            &wefton_contracts::model_ids::SeatPool::new("xai.grok", None, None, None),
            false,
            SystemTime::now(),
        )
        .unwrap();
    assert!(held.is_none(), "{held:?}");
    assert_eq!(h.invocation_count(), 2);
}

#[test]
fn fresh_exhaustion_outside_default_pools_skips_probe() {
    let h = grok_fixture(1);
    h.set
        .handles()
        .prepare_turn_usage(
            PROJECT,
            Some(&wefton_contracts::usage_records::UsageTurn {
                agent_id: WORKER.into(),
                turn_id: "t1".into(),
            }),
            &wefton_contracts::model_ids::SeatPool::new("xai.grok", None, None, None),
            false,
            None,
            SystemTime::now(),
        )
        .unwrap();
    assert_eq!(h.invocation_count(), 1);
    assert!(
        h.set
            .handles()
            .quota_before_turn(
                PROJECT,
                ACTOR,
                &wefton_contracts::model_ids::SeatPool::new("xai.grok", None, None, None),
                false,
                SystemTime::now()
            )
            .unwrap()
            .is_some()
    );
}

#[test]
fn an_exhausted_model_alias_does_not_trigger_an_extra_probe() {
    let mut h = PaceHarness::new("held-alias");
    super::review2::install_grok_transport(&mut h);
    register(
        &h,
        "xai.grok",
        r#"echo '{"payAsYouGo":{"mode":"none","usedCents":0},"plan":"fixture","status":"ok","period":"weekly","usedPercent":2,"resetsAt":"2099-01-01T00:00:00.000Z"}'"#,
    );
    let state = h.set.state_inputs().unwrap().state.clone();
    state
        .project_store(PROJECT)
        .unwrap()
        .update("agents", WORKER, None, &mut |row| {
            row.fields
                .insert("runtimePluginId".into(), text("xai.grok"));
            row.fields.insert("modelId".into(), text("grok-wire"));
            row.fields.insert("effort".into(), text("high"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let catalog = JsonValue::Array(vec![JsonValue::Object(
        [
            ("cli".into(), text("xai.grok")),
            ("model".into(), text("Grok Fancy")),
            ("cliId".into(), text("grok-wire")),
            ("efforts".into(), JsonValue::Array(vec![text("high")])),
        ]
        .into(),
    )]);
    state
        .store()
        .update("model-policy", "policy", None, &mut |row| {
            row.fields.insert("catalog".into(), catalog.clone());
            Ok(Some(row.clone()))
        })
        .unwrap();
    let binding = h
        .set
        .handles()
        .bindings(PROJECT)
        .unwrap()
        .into_iter()
        .find(|binding| binding.agent_id.as_deref() == Some(WORKER))
        .unwrap();
    let now = SystemTime::now();
    let read = read_parse::normalize_read(
        &binding,
        &["weekly".into()],
        &ParseOutcome::Windows(vec![read_parse::ParsedWindow {
            runtime: "xai.grok".into(),
            pool: "default".into(),
            window: "weekly".into(),
            used_percent: 100.0,
            remaining_percent: 0.0,
            resets_at: now + Duration::from_secs(7200),
            limited: None,
            experimental: false,
            model_scope: Some("Grok Fancy".into()),
        }]),
    );
    let reads = wefton_usage::read_state::read_state(state);
    wefton_usage::read_state::record_read(&reads, &binding, &read, now).unwrap();
    let before = reads
        .snapshot(&binding)
        .unwrap()
        .health
        .latest_attempt
        .attempt_id;
    record_leader(&h);
    h.queue_message("held-alias", "continue the work");
    let error = h
        .run_session_once(Some(20_000))
        .expect_err("the exhausted group holds the turn");
    assert_eq!(
        error.details.get("reason"),
        Some(&text("turn_quota_held")),
        "{error:?}"
    );
    assert_eq!(
        reads
            .snapshot(&binding)
            .unwrap()
            .health
            .latest_attempt
            .attempt_id,
        before,
        "a known exhausted group must be checked before probing its alias"
    );
    let hold = h
        .set
        .handles()
        .quota_before_turn(
            PROJECT,
            ACTOR,
            &wefton_contracts::model_ids::SeatPool::new("xai.grok", None, Some("grok-wire"), None),
            false,
            now,
        )
        .unwrap();
    assert!(hold.is_some(), "the exhausted model group must stay held");
}

#[test]
fn unprepared_admission_refreshes_stale_omitted_window() {
    use wefton_feature_ports::usage::{PreTurnAdmission, TurnReservationRequest};
    let h = PaceHarness::new("unprepared");
    seed_window(&h, CODEX, "five_hour", 5.0, 3700);
    seed_window(&h, CODEX, "weekly", 5.0, 1);
    h.write_usage_source("healthy", 95.0, 7200);
    let state = h.set.state_inputs().unwrap().state.clone();
    let lock =
        wefton_state_ports::store::project_lock::ProjectLock::acquire(state.store(), PROJECT)
            .unwrap();
    let work = wefton_contracts::platform_tree_records::WorkIdentity {
        interface_revision: "1".into(),
        schema_version: 1,
        request_id: "req-idem-1".into(),
        scope: wefton_contracts::platform_records::PlatformScope {
            os: "linux".into(),
            user_identity: ACTOR.into(),
            data_dir_identity: h.dir.path().to_string_lossy().into_owned(),
            project_id: Some(PROJECT.into()),
        },
        reason_code: "turn".into(),
        project_id: PROJECT.into(),
        agent_id: WORKER.into(),
        run_id: "run-idem-1".into(),
        session_id: "session-idem-1".into(),
        turn_id: Some("turn-idem-1".into()),
        attempt_id: "attempt-idem-1".into(),
        request_message_ids: vec!["msg-idem-1".into()],
        task_ids: vec![],
        runtime_id: "openai.codex".into(),
        mode: "worker".into(),
        context_identity_ref: "ctx-idem-1".into(),
        owner_epoch: 1,
        checkpoint_ref: None,
        stop_intent_revision: 0,
        predecessor_attempt_id: None,
    };
    let token = wefton_feature_ports::usage::__mint_from_session_grant(PROJECT, ACTOR, &work);
    let req = TurnReservationRequest {
        project_id: PROJECT.into(),
        runtime_plugin_id: "openai.codex".into(),
        agent_id: WORKER.into(),
        message_id: "msg-idem-1".into(),
        attempt: 1,
        now: SystemTime::now(),
    };
    let decision = h
        .set
        .handles()
        .admit_turn(
            &req,
            ACTOR,
            &wefton_contracts::model_ids::SeatPool::new(&req.runtime_plugin_id, None, None, None),
            false,
            &token,
            &lock,
        )
        .unwrap();
    lock.release().unwrap();
    assert!(
        matches!(decision, PreTurnAdmission::QuotaHeld(_)),
        "{decision:?}"
    );
    assert!(h.reservations().is_empty());
}

#[test]
fn a_lift_lets_one_projects_paced_work_go_on() {
    let h = PaceHarness::new("lift");
    h.write_usage_source("healthy", 63.0, 7 * 86400 / 2 - 3600);
    super::record_leader(&h);
    h.queue_message("weekly-trigger", "work");
    h.run_session_once(None)
        .expect_err("weekly pacing must hold");
    let told = super::notices(&h).join("\n");
    assert!(
        told.contains("pacing waits until")
            && told.contains("wefton runtime-hold clear --pool openai.codex --project"),
        "{told}"
    );
    let args = [
        "runtime-hold",
        "clear",
        "--pool",
        "openai.codex#default",
        "--project",
        PROJECT,
        "--for",
        "1h",
        "--actor",
        "human:owner",
    ]
    .map(String::from);
    let mut out = Vec::new();
    wefton::runtime_hold_command::run(&args, &context(&h), &mut out).unwrap();
    let out = String::from_utf8(out).unwrap();
    assert!(out.contains("pacingLiftedUntil"), "{out}");
    h.run_session_once(None).expect("the lift admits the work");
}

#[test]
fn a_lift_changes_nothing_when_the_usage_reading_cannot_be_renewed() {
    let h = PaceHarness::new("lift-unread");
    let args = [
        "runtime-hold",
        "clear",
        "--pool",
        CODEX,
        "--project",
        PROJECT,
        "--actor",
        "human:owner",
    ]
    .map(String::from);
    wefton::runtime_hold_command::run(&args, &context(&h), &mut Vec::new()).unwrap();
    // An old reading and a source that no longer answers.
    seed_window(&h, CODEX, "weekly", 40.0, 7200);
    std::fs::write(&h.source_bin, "#!/bin/sh\nexit 3\n").unwrap();
    let held = h.set.handles().quota_before_turn(
        PROJECT,
        ACTOR,
        &wefton_contracts::model_ids::SeatPool::new(CODEX, None, None, None),
        false,
        SystemTime::now(),
    );
    assert!(matches!(held, Ok(None)), "{held:?}");
}

#[test]
fn quotaread_vendor_duration_and_scope_reach_turn_admission() {
    let h = PaceHarness::new("vendor-window");
    let reset = h.base_epoch_secs + 25 * 86_400;
    let reply = serde_json::json!({
        "id": 2,
        "result": {"rateLimitsByLimitId": {
            "codex": {
                "primary": {"usedPercent": 25, "windowDurationMins": 43200, "resetsAt": reset},
                "secondary": {"usedPercent": 97, "resetsAt": reset},
            },
            "spark": {
                "limitName": "GPT-5.3-Codex-Spark",
                "primary": {"usedPercent": 100, "windowDurationMins": 60, "resetsAt": reset},
            },
        }},
    });
    let source = format!(
        r#"#!/bin/sh
while read -r request; do
  case "$request" in *"account/rateLimits/read"*) break ;; esac
done
printf '%s\n' '{{"id":1,"result":{{}}}}' '{reply}'
"#
    );
    // PaceHarness already installed this executable path for the source fake.
    std::fs::write(&h.source_bin, source).unwrap();
    h.queue_message("quota-duration", "work");
    h.run_session_once(None)
        .expect("the regular model has headroom through both main windows");
    let handles = h.set.handles();
    let now = SystemTime::now();
    let hold = handles
        .quota_before_turn(
            PROJECT,
            ACTOR,
            &wefton_contracts::model_ids::SeatPool::new(
                CODEX,
                None,
                Some("gpt-5.3-codex-spark"),
                None,
            ),
            false,
            now,
        )
        .unwrap()
        .expect("the named model is exhausted");
    assert_eq!(hold.pool, "spark");
    assert_eq!(hold.window, "60m");
    assert_eq!(
        hold.resets_at,
        Some(UNIX_EPOCH + Duration::from_secs(reset as u64))
    );
}

#[test]
fn real_iso_quotaread_large_vendor_list_keeps_the_account_limit_at_turn_entry() {
    let h = PaceHarness::new("many-limits");
    let reset = h.base_epoch_secs + 3600;
    let mut limits = serde_json::Map::new();
    for n in 0..32 {
        limits.insert(format!("a{n:02}"), serde_json::json!({}));
    }
    limits.insert(
        "codex".into(),
        serde_json::json!({
            "primary": {"usedPercent": 100, "windowDurationMins": 300, "resetsAt": reset}
        }),
    );
    let reply = serde_json::json!({"id": 2, "result": {"rateLimitsByLimitId": limits}});
    let source = format!(
        r#"#!/bin/sh
while read -r request; do
  case "$request" in *"account/rateLimits/read"*) break ;; esac
done
printf '%s\n' '{{"id":1,"result":{{}}}}' '{reply}'
"#
    );
    std::fs::write(&h.source_bin, source).unwrap();
    h.queue_message("many-limits", "work");
    let error = h
        .run_session_once(None)
        .expect_err("an exhausted account must hold the turn");
    assert_eq!(
        error.details.get("reason"),
        Some(&text("turn_quota_held")),
        "{error:?}"
    );
    assert!(h.reservations().is_empty());
}

const TERRA: &str = "gpt-5.6-terra";

fn codex_allowances(h: &PaceHarness, account: u32, model: u32) {
    let reply = serde_json::json!({
        "id": 2,
        "result": {"rateLimitsByLimitId": {
            "codex": {"primary": {"usedPercent": account, "windowDurationMins": 300, "resetsAt": h.base_epoch_secs + 600}},
            (TERRA): {"primary": {"usedPercent": model, "windowDurationMins": 300, "resetsAt": h.base_epoch_secs + 3600}}
        }}
    });
    let source = format!(
        r#"#!/bin/sh
while read -r request; do
  case "$request" in *"account/rateLimits/read"*) break ;; esac
done
printf '%s\n' '{{"id":1,"result":{{}}}}' '{reply}'
"#
    );
    std::fs::write(&h.source_bin, source).unwrap();
}

#[test]
fn real_iso_quotahold_codex_measured_windows_keep_separate_deadlines() {
    let h = PaceHarness::new("separate-deadlines");
    codex_allowances(&h, 100, 100);
    h.queue_message("both-full", "work");
    let mut request = crate::harness::sessions::host_request(WORKER, PROJECT, ACTOR);
    request.model = Some(TERRA.into());
    let error = h.set.handles().run_host(&request).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&text("turn_quota_held")),
        "{error:?}"
    );
    let store = h.set.state_inputs().unwrap().state.store();
    let holds = runtime_holds::peek_all(store, 0).unwrap();
    assert_eq!(holds.len(), 2, "{holds:?}");
    for (key, seconds) in [("default", 600), (TERRA, 3600)] {
        let hold = holds.iter().find(|h| h.quota_group() == key).unwrap();
        assert_eq!(hold.reason, runtime_holds::MEASURED_PLAN_LIMIT);
        assert_eq!(
            runtime_holds::deadline(hold),
            Some((h.base_epoch_secs as u64 + seconds) * 1000)
        );
    }
    for (model, seconds) in [(TERRA, 3600), ("gpt-5.6-mini", 600)] {
        let wait = h
            .set
            .handles()
            .quota_peek(
                PROJECT,
                Some(WORKER),
                &wefton_contracts::model_ids::SeatPool::new(CODEX, None, Some(model), None),
                SystemTime::now(),
            )
            .unwrap()
            .expect("the seat is still covered");
        assert_eq!(
            wait.resets_at,
            UNIX_EPOCH.checked_add(Duration::from_secs(h.base_epoch_secs as u64 + seconds))
        );
    }
    assert!(h.reservations().is_empty());
}

#[test]
fn real_iso_quotahold_fresh_read_rechecks_the_failed_seat_scope() {
    let h = PaceHarness::new("fresh-side");
    let handles = h.set.handles();
    let state = &h.set.state_inputs().unwrap().state;
    // The preceding turn reported headroom, so admission can use that
    // sample. The undated rate failure must ask again after the turn.
    let family = read_parse::select_family(&read_parse::source_families().unwrap(), CODEX).unwrap();
    let parsed = read_parse::parse_source_output(
        &family,
        &format!(
            r#"{{"id":2,"result":{{"rateLimits":{{"primary":{{"usedPercent":5,"windowDurationMins":300,"resetsAt":{}}}}}}}}}"#,
            h.base_epoch_secs + 600
        ),
    );
    wefton_usage::quota_events::save(
        state.clone(),
        handles.as_ref(),
        PROJECT,
        WORKER,
        CODEX,
        &parsed,
        SystemTime::now(),
    )
    .unwrap();
    codex_allowances(&h, 10, 100);
    h.queue_message("no-date", "harness-fail:rate-limited");
    let mut request = crate::harness::sessions::host_request(WORKER, PROJECT, ACTOR);
    request.model = Some(TERRA.into());
    let error = handles.run_host(&request).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&text("runtime_quota_held")),
        "{error:?}"
    );
    assert_eq!(error.details["quota_group"], text(TERRA));
    let holds = runtime_holds::peek_all(state.store(), 0).unwrap();
    assert_eq!(holds.len(), 1);
    assert_eq!(holds[0].quota_group(), TERRA);
    assert_eq!(
        runtime_holds::deadline(&holds[0]),
        Some((h.base_epoch_secs as u64 + 3600) * 1000)
    );
}

#[test]
fn real_iso_quotahold_probe_releases_only_the_allowance_with_room() {
    use wefton_contracts::model_ids::SeatPool;
    for (account, side, remaining) in [
        (97, 94, ""),
        (94, 97, ""),
        (100, 94, "default"),
        (94, 100, TERRA),
    ] {
        let h = PaceHarness::new("separate-room");
        h.set_usage_policy(JsonValue::Object(BTreeMap::new()));
        let state = &h.set.state_inputs().unwrap().state;
        let store = state.store();
        let handles = h.set.handles();
        let seat = SeatPool::new(CODEX, None, Some(TERRA), None);
        let at = UNIX_EPOCH + Duration::from_secs(h.base_epoch_secs as u64);
        codex_allowances(&h, 100, 100);
        let full = handles
            .fresh_quota_exhausted(PROJECT, Some(WORKER), &seat, None, at)
            .unwrap()
            .expect("two fresh full windows");
        assert_eq!(full.limits.len(), 2);
        let binding = handles
            .bindings(PROJECT)
            .unwrap()
            .into_iter()
            .find(|b| b.agent_id.as_deref() == Some(WORKER))
            .unwrap();
        let snapshot = wefton_usage::read_state::read_state(state.clone())
            .snapshot(&binding)
            .unwrap();
        wefton_sessions::runtime_pool_holds::record_probe(store, &snapshot, at, &mut || Ok(()))
            .unwrap();
        assert_eq!(runtime_holds::peek_all(store, 0).unwrap().len(), 2);
        codex_allowances(&h, account, side);
        let later = at + Duration::from_secs(1);
        let answer = handles
            .fresh_quota_exhausted(PROJECT, Some(WORKER), &seat, None, later)
            .unwrap();
        assert_eq!(answer.is_some(), account == 100 || side == 100);
        let holds = runtime_holds::peek_all(store, 0).unwrap();
        if remaining.is_empty() {
            assert!(holds.is_empty(), "{account} {side} {holds:?}");
            continue;
        }
        assert_eq!(holds.len(), 1, "{account} {side} {holds:?}");
        assert_eq!(holds[0].quota_group(), remaining);
    }
}

#[test]
fn real_iso_holdfix_new_plan_retires_missing_model_and_old_window() {
    let h = PaceHarness::new("changed-plan");
    let state = &h.set.state_inputs().unwrap().state;
    let store = state.store();
    let handles = h.set.handles();
    let binding = handles
        .bindings(PROJECT)
        .unwrap()
        .into_iter()
        .find(|b| b.agent_id.as_deref() == Some(WORKER))
        .unwrap();
    let reads = wefton_usage::read_state::read_state(state.clone());
    let at = UNIX_EPOCH + Duration::from_secs(h.base_epoch_secs as u64 - 10);
    codex_allowances(&h, 100, 100);
    let seat = wefton_contracts::model_ids::SeatPool::new(CODEX, None, Some(TERRA), None);
    handles
        .fresh_quota_exhausted(PROJECT, Some(WORKER), &seat, None, at)
        .unwrap()
        .unwrap();
    let snapshot = reads.snapshot(&binding).unwrap();
    wefton_sessions::runtime_pool_holds::record_probe(store, &snapshot, at, &mut || Ok(()))
        .unwrap();
    assert_eq!(runtime_holds::peek_all(store, 0).unwrap().len(), 2);
    let hold = runtime_holds::peek_all(store, 0).unwrap().remove(0);
    let hint = wefton_usage::quota_note::for_hold(
        state.as_ref(),
        PROJECT,
        &hold,
        at + Duration::from_secs(9),
    )
    .unwrap();
    for part in [
        "openai.codex",
        "five_hour",
        "9s ago",
        "9 秒前",
        "30 minutes",
        "30 分鐘",
        "wefton usage",
        "--runtime",
    ] {
        assert!(hint.contains(part), "{hint}");
    }
    h.write_usage_source("healthy", 2.0, 7200);
    let s = status(&h);
    assert_eq!(row(&s, CODEX, "weekly")["held"], false);
    assert!(runtime_holds::peek_all(store, 0).unwrap().is_empty());
    let after = reads.snapshot(&binding).unwrap();
    assert_eq!(after.last_good_readings.len(), 2);
    assert!(
        after
            .last_good_readings
            .iter()
            .all(|r| r.used_percent == Some(2.0))
    );
    assert!(
        handles
            .quota_before_turn(PROJECT, ACTOR, &seat, false, SystemTime::now())
            .unwrap()
            .is_none()
    );
}

#[test]
fn real_iso_holdfix_old_exhaustion_cannot_create_a_hold_or_release_one() {
    let h = PaceHarness::new("old-reading");
    seed_window(&h, CODEX, "weekly", 100.0, 3700);
    let peek = || {
        h.set
            .handles()
            .quota_peek(
                PROJECT,
                Some(WORKER),
                &wefton_contracts::model_ids::SeatPool::new(CODEX, None, None, None),
                SystemTime::now(),
            )
            .unwrap()
    };
    assert!(peek().is_none());
    set_hold(&h, CODEX, "default", HoldKind::Quota { reset_at: None });
    seed_window(&h, CODEX, "weekly", 1.0, 3650);
    assert!(peek().is_some());
}

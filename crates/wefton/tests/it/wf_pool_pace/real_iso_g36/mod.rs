//! ACCEPTANCE: Usage status, quota holds and recovery.

use super::*;
use wefton_feature_ports::usage::UsageService;

fn register(h: &PaceHarness, runtime: &str, script: &str) {
    let bin = h.dir.path().join(runtime);
    std::fs::write(&bin, format!("#!/bin/sh\n{script}\n")).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();
    let manifest=wefton_plugin_rules::manifest::parse_manifest_text(
        &format!(r#"{{"apiVersion":"wefton.dev/v1alpha1","kind":"AgentRuntimePlugin","metadata":{{"id":"{runtime}"}},"spec":{{"transport":{{"driver":"native-rpc"}}}}}}"#),
        wefton_plugin_rules::manifest::ManifestFormat::Json).unwrap();
    wefton_plugins::registry::n01_runtime_ready::mark_ready(
        h.set.state_inputs().unwrap().state.filesystem(),
        &wefton_plugins::registry::n01_runtime_ready::ReadyRuntime {
            id: runtime,
            plugin_version: "1.0.0",
            binary_path: bin.to_str().unwrap(),
            digest: &"ab".repeat(32),
            manifest: &manifest,
            actor: ACTOR,
            tested_at: UNIX_EPOCH + Duration::from_secs(1_794_000_000),
            data_dir_identity: "",
            schema_hash: None,
            source_path: None,
            outside_sandbox: true,
        },
    )
    .unwrap();
}

fn status(h: &PaceHarness) -> serde_json::Value {
    let value = h.set.handles().usage_status(PROJECT, ACTOR).unwrap();
    serde_json::from_str(&wefton_usage_rules::present::json_text(&value)).unwrap()
}

fn row<'a>(status: &'a serde_json::Value, runtime: &str, window: &str) -> &'a serde_json::Value {
    status["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["runtime"] == runtime && r["window"] == window)
        .unwrap_or_else(|| panic!("missing {runtime}/{window}: {status}"))
}

fn pool_row<'a>(
    status: &'a serde_json::Value,
    runtime: &str,
    window: &str,
    pool: &str,
) -> &'a serde_json::Value {
    status["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["runtime"] == runtime && r["window"] == window && r["pool"] == pool)
        .unwrap_or_else(|| panic!("missing {runtime}/{window}/{pool}: {status}"))
}

#[test]
fn ready_without_agents_and_recorded_muse_windows() {
    let h = PaceHarness::new("default");
    let reset = h.base_epoch_secs + 3600;
    register(
        &h,
        "meta.muse",
        &format!(
            r#"test "$*" = 'usage --json' || exit 3
echo '{{"allowance":{{"window":{{"resetsAtMs":{reset}000,"usedPercent":71}},"weekly":{{"resetsAtMs":{reset}000,"usedPercent":27}}}}}}'"#
        ),
    );
    register(&h, "google.agy", "exit 3");
    let s = status(&h);
    let short = row(&s, "meta.muse", "short");
    assert_eq!(short["remaining_percent"], 29.0);
    assert_eq!(short["held"], true);
    assert_eq!(short["line_used_percent"], 70.0);
    assert_eq!(row(&s, "meta.muse", "weekly")["held"], false);
    for window in ["five_hour", "weekly"] {
        let agy = row(&s, "google.agy", window);
        assert_eq!(agy["source"], "unknown");
        // Antigravity has a reader now: its failed read is recorded and
        // the row says since when, not "error text only".
        assert_eq!(agy["reason"], "usage_field_not_known");
        assert!(agy["used_percent"].is_null());
        assert!(
            agy["hint"]
                .as_str()
                .is_some_and(|hint| hint.contains("not readable since")),
            "{}",
            agy["hint"]
        );
    }
    let installed = h.usage_status_json();
    assert_eq!(row(&installed, "google.agy", "weekly")["held"], false);
}

#[test]
fn codex_status_refreshes_and_deduplicates() {
    let h = PaceHarness::new("age");
    h.write_usage_source("healthy", 61.0, 7 * 86400 / 2 - 3600);
    let s = status(&h);
    let w = row(&s, "openai.codex", "weekly");
    assert_eq!(w["source"], "live");
    assert_eq!(w["used_percent"], 61.0);
    assert!(w["age_secs"].as_u64().unwrap() < 10);
    assert_eq!(w["held"], true);
    assert!((w["line_used_percent"].as_f64().unwrap() - 60.0).abs() < 0.01);
    assert_eq!(h.invocation_count(), 1);
    h.write_usage_source("healthy", 60.0, 7 * 86400 / 2 - 3600);
    assert_eq!(row(&status(&h), "openai.codex", "weekly")["held"], false);
}

fn record_leader(h: &PaceHarness) {
    let store = h
        .set
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    store
        .insert(
            "leader-record",
            &InsertRecord {
                id: PROJECT.into(),
                fields: [("leaderId".into(), text(LEADER))].into(),
            },
        )
        .unwrap();
}
fn notices(h: &PaceHarness) -> Vec<String> {
    let store = h
        .set
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    store
        .list("messages", &|row| {
            row.fields.get("to") == Some(&text(LEADER))
        })
        .unwrap()
        .iter()
        .map(|r| format!("{:?}", r.fields["body"]))
        .collect()
}

#[test]
fn real_iso_husage_codex_seat_obeys_the_weekly_pacing_line() {
    use wefton_feature_ports::sessions::SeatStartStatus;
    let h = PaceHarness::new("weekly-seat");
    h.write_usage_source("healthy", 63.0, 7 * 86400 / 2 - 3600);
    let saved = status(&h);
    let weekly = row(&saved, "openai.codex", "weekly");
    assert_eq!(weekly["held"], true);
    let seat = h.set.handles().check_seat_start(PROJECT, WORKER).unwrap();
    let SeatStartStatus::Cannot {
        code,
        reason,
        ends_at,
    } = seat
    else {
        panic!("the paced seat was offered for work");
    };
    assert_eq!(code, "turn_quota_held", "{reason}");
    assert!(reason.contains("pacing"), "{reason}");
    assert_eq!(
        ends_at.unwrap(),
        weekly["hold_until"].as_str().unwrap().replace(".000Z", "Z")
    );
    assert_eq!(h.invocation_count(), 1, "checking a seat must not probe");
    h.write_usage_source("healthy", 60.0, 7 * 86400 / 2 - 3600);
    status(&h);
    assert_eq!(
        h.set.handles().check_seat_start(PROJECT, WORKER).unwrap(),
        SeatStartStatus::CanStart
    );
}

#[test]
fn real_iso_husage_paced_turn_retries_at_the_line_before_reset() {
    let h = PaceHarness::new("weekly-retry");
    h.write_usage_source("healthy", 63.0, 7 * 86400 / 2 - 3600);
    record_leader(&h);
    h.queue_message("weekly-trigger", "work");
    let error = h.run_session_once(None).expect_err("weekly pacing");
    let saved = h.usage_status_json();
    let weekly = row(&saved, "openai.codex", "weekly");
    let until = weekly["hold_until"].as_str().unwrap();
    assert_ne!(weekly["reset_at_utc"], until);
    let retry = wefton_foundation::runtime_time::parse_iso_time(until).unwrap();
    let ms = retry.duration_since(UNIX_EPOCH).unwrap().as_millis() as u64;
    assert_eq!(
        error.details.get("reset_at_ms"),
        Some(&num(ms)),
        "{error:?}"
    );
    assert!(h.reservations().is_empty());
}

#[test]
fn weekly_hold_once_and_resume_same_work() {
    let h = PaceHarness::new("weekly");
    h.write_usage_source("healthy", 63.0, 7 * 86400 / 2 - 3600);
    record_leader(&h);
    h.queue_message("weekly-trigger", "work");
    for _ in 0..2 {
        let error = h
            .run_session_once(None)
            .expect_err("weekly pacing must hold");
        assert_eq!(
            error.details.get("reason"),
            Some(&text("turn_quota_held")),
            "{error:?}"
        );
        assert!(h.reservations().is_empty());
    }
    let n = notices(&h);
    assert_eq!(n.len(), 1, "{n:?}");
    for part in ["openai.codex", "weekly", "63", "reset", "重設"] {
        assert!(n[0].contains(part), "{n:?}");
    }
    h.write_usage_source("healthy", 25.0, 7 * 86400 / 2 - 3600);
    h.run_session_once(None)
        .expect("fresh recovery admits queued work");
    assert_eq!(h.reservations().len(), 1);
}

#[test]
fn mid_turn_quota_waits_without_terminal_settlement() {
    let h = PaceHarness::new("mid-turn");
    record_leader(&h);
    let id = h.queue_message("quota-turn", "harness-fail:rate-limited:quota-once");
    let started = u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap();
    let e = h.run_session_once(None).unwrap_err();
    assert_eq!(
        e.details.get("reason"),
        Some(&text("runtime_quota_held")),
        "{e:?}"
    );
    let state = &h.set.state_inputs().unwrap().state;
    let holds = wefton_usage::runtime_holds::peek_all(state.store(), 0).unwrap();
    assert_eq!(holds.len(), 1);
    // Codex reported the reset alongside its usageLimitExceeded error.
    let wefton_usage::runtime_holds::HoldKind::Quota {
        reset_at: Some(reset),
    } = holds[0].kind
    else {
        panic!("quota hold with a reset expected, got {:?}", holds[0]);
    };
    let wait = (60 + 19) * 60_000;
    assert!(
        (started + wait..=holds[0].set_at + wait).contains(&reset),
        "expected the vendor's 79-minute reset, got {reset}"
    );
    let store = state.project_store(PROJECT).unwrap();
    assert_eq!(
        store.get("messages", &id).unwrap().unwrap().fields["delivery_state"],
        text("QUEUED")
    );
    assert!(store.list("settled-replies", &|_| true).unwrap().is_empty());
    assert_eq!(notices(&h).len(), 1);
    assert_eq!(
        h.run_session_once(None).unwrap_err().details.get("reason"),
        Some(&text("runtime_quota_held"))
    );
    assert_eq!(notices(&h).len(), 1);
    assert_eq!(
        row(&h.usage_status_json(), "openai.codex", "weekly")["held"],
        true
    );
    // A fresh, complete account sample can lift the default pool hold.
    assert_eq!(row(&status(&h), "openai.codex", "weekly")["held"], false);
    h.run_session_once(None)
        .expect("same message after quota recovery");
    assert_eq!(
        h.reservations().len(),
        2,
        "each started turn consumes its own reservation"
    );
    assert_eq!(notices(&h).len(), 1);
    assert_ne!(
        store.get("messages", &id).unwrap().unwrap().fields["delivery_state"],
        text("QUEUED")
    );
}

#[test]
fn muse_short_boundary_and_recovery() {
    let h = PaceHarness::new("muse-boundary");
    let reset = h.base_epoch_secs + 7200;
    let state = &h.set.state_inputs().unwrap().state;
    state
        .project_store(PROJECT)
        .unwrap()
        .update("agents", WORKER, None, &mut |r| {
            r.fields.insert("runtimePluginId".into(), text("meta.muse"));
            Ok(Some(r.clone()))
        })
        .unwrap();
    for (pct, held) in [(70, false), (71, true), (100, true), (12, false)] {
        register(
            &h,
            "meta.muse",
            &format!(
                r#"test "$*" = 'usage --json' || exit 3
echo '{{"schemaVersion":1,"window":{{"resetsAtMs":{reset}000,"usedPercent":{pct}}},"weekly":{{"resetsAtMs":{reset}000,"usedPercent":27}}}}'"#
            ),
        );
        let hold = h
            .set
            .handles()
            .quota_before_turn(
                PROJECT,
                ACTOR,
                &wefton_contracts::model_ids::SeatPool::new("meta.muse", None, None, None),
                false,
                SystemTime::now(),
            )
            .unwrap();
        assert_eq!(hold.is_some(), held, "{pct}");
        assert_eq!(row(&status(&h), "meta.muse", "short")["held"], held);
    }
}

#[test]
fn agy_error_text_hold_visible_and_expires() {
    use wefton_usage::runtime_holds::{self, HoldKey};
    let h = PaceHarness::new("agy");
    register(&h, "google.agy", "exit 3");
    let state = &h.set.state_inputs().unwrap().state;
    let runtime = "google.agy";
    let now = SystemTime::now();
    let ms = now.duration_since(UNIX_EPOCH).unwrap().as_millis() as u64;
    // Words never set the end: an inferred quota hold ends at the next
    // live reading or after the ordinary cap.
    let failure = wefton_session_rules::runtime_failure::turn_failure(
        &wefton_contracts::vendor_fault::VendorFault {
            class: Some(wefton_contracts::turn_contract::FailureClass::QuotaExhausted),
            words: wefton_contracts::vendor_fault::VendorWords::from_vendor_channel(
                "quota reached. Resets in 1h19m",
                &[],
            ),
        },
        &[],
        Some("Gemini Neon"),
        None,
        now,
    );
    let seat = wefton_contracts::model_ids::SeatPool::new(runtime, None, Some("Gemini Neon"), None);
    let key = HoldKey::of_seat(state.store(), &seat).unwrap();
    assert_eq!(key.quota_group(), "gemini");
    let mut relay = || Ok(());
    wefton_sessions::runtime_pool_holds::failure(
        state.store(),
        &seat,
        ms,
        &failure,
        1,
        60000,
        0.5,
        &mut relay,
    )
    .unwrap();
    let s = status(&h);
    let check = |model: &str, at: SystemTime| {
        h.set
            .handles()
            .quota_before_turn(
                PROJECT,
                ACTOR,
                &wefton_contracts::model_ids::SeatPool::new(runtime, None, Some(model), None),
                false,
                at,
            )
            .unwrap()
    };
    let hold = check("Gemini Neon", now).expect("quota text must also hold the admission service");
    assert!(hold.hint.contains("quota exhausted") && hold.hint.contains("重設"));
    assert_eq!(
        hold.resets_at,
        Some(
            UNIX_EPOCH
                + Duration::from_millis(
                    ms + wefton_session_rules::runtime_failure::QUOTA_HOLD_END_CAP_MS
                )
        )
    );
    assert!(check("claude", now).is_none());
    assert!(
        check(
            "Gemini Neon",
            now + Duration::from_millis(
                wefton_session_rules::runtime_failure::QUOTA_HOLD_END_CAP_MS
            )
        )
        .is_none()
    );
    // The refusal names a Gemini model: its pools' rows are held, the
    // other pool's rows are not.
    let five = pool_row(&s, runtime, "five_hour", "gemini");
    assert!(five.get("model_family").is_none());
    assert!(
        five["hint"]
            .as_str()
            .is_some_and(|hint| hint.contains("not readable since")),
        "{}",
        five["hint"]
    );
    assert_eq!(five["held"], true);
    assert_eq!(pool_row(&s, runtime, "five_hour", "3p")["held"], false);
    assert_eq!(five["source"], "unknown");
    assert_eq!(five["reset_at_utc"], five["reset"]);
    assert_eq!(
        five["reset_at_utc"],
        wefton_usage_rules::present::quota_utc_timestamp(
            UNIX_EPOCH
                + Duration::from_millis(
                    ms + wefton_session_rules::runtime_failure::QUOTA_HOLD_END_CAP_MS
                )
        )
    );
    assert!(
        runtime_holds::load(
            state.store(),
            &key,
            ms + wefton_session_rules::runtime_failure::QUOTA_HOLD_END_CAP_MS - 1,
            &mut relay
        )
        .unwrap()
        .is_some()
    );
    wefton_sessions::runtime_pool_holds::admit(
        state.store(),
        &seat,
        ms + wefton_session_rules::runtime_failure::QUOTA_HOLD_END_CAP_MS,
        &mut relay,
    )
    .expect("self resume");
    assert_eq!(
        pool_row(&status(&h), runtime, "five_hour", "gemini")["held"],
        false
    );
}

#[test]
fn authenticated_codex_notification_survives_unavailable_query() {
    let h = PaceHarness::new("rpc-notification");
    record_leader(&h);
    h.queue_message("codex-events", "harness-usage:weekly");
    h.run_session_once(None).unwrap();
    std::fs::write(&h.source_bin, "#!/bin/sh\nexit 2\n").unwrap();
    let s = status(&h);
    let w = row(&s, "openai.codex", "weekly");
    assert_eq!(w["used_percent"], 54.0);
    assert_eq!(w["source"], "cache");
    assert_eq!(w["held"], true);
    assert!(!s.to_string().contains("unrelated-metadata"));
    h.queue_message("codex-events-next", "wait");
    let error = h.run_session_once(None).unwrap_err();
    assert_eq!(error.details["reason"], text("turn_quota_held"));
    assert_eq!(notices(&h).len(), 1);
}

#[test]
fn installed_status_does_not_launch_unsigned_source() {
    let h = PaceHarness::new("guard");
    let s = h.usage_status_json();
    let unknown = row(&s, "openai.codex", "unknown");
    assert_eq!(unknown["source"], "unknown");
    assert!(unknown["age_secs"].is_null());
    assert!(unknown["used_percent"].is_null());
    assert_eq!(h.invocation_count(), 0);
}

#[test]
fn pending_notice_retries_on_held_admission() {
    use wefton_usage::runtime_holds::{self, HoldKey, HoldKind, RuntimeHold};
    let h = PaceHarness::new("pending-notice");
    record_leader(&h);
    h.queue_message("pending", "work");
    let state = &h.set.state_inputs().unwrap().state;
    let at = h.base_epoch_secs as u64 * 1000;
    let reset = at + 4_740_000;
    runtime_holds::set(
        state.store(),
        RuntimeHold {
            key: HoldKey::new("openai.codex", "default").unwrap(),
            set_at: at,
            reason: "quota".into(),
            kind: HoldKind::Quota {
                reset_at: Some(reset),
            },
            notice_sent: false,
        },
        "system",
        &mut || Ok(()),
    )
    .unwrap();
    for _ in 0..2 {
        let error = h.run_session_once(None).unwrap_err();
        assert_eq!(error.details["reason"], text("runtime_quota_held"));
        assert_eq!(notices(&h).len(), 1);
    }
    let sent = notices(&h);
    for part in [
        "openai.codex",
        "quota exhausted",
        "reset",
        "重設",
        &reset.to_string(),
    ] {
        assert!(sent[0].contains(part), "{sent:?}");
    }
    assert!(h.reservations().is_empty());
}

#[test]
fn partial_muse_query_preserves_missing_window_until_reset() {
    let h = PaceHarness::new("muse-partial");
    let reset = h.base_epoch_secs + 7200;
    let query = |body: &str| register(&h, "meta.muse", &format!("echo '{body}'"));
    let check = |at: SystemTime| {
        h.set
            .handles()
            .quota_before_turn(
                PROJECT,
                ACTOR,
                &wefton_contracts::model_ids::SeatPool::new("meta.muse", None, None, None),
                false,
                at,
            )
            .unwrap()
    };
    query(&format!(
        r#"{{"allowance":{{"window":{{"resetsAtMs":{reset}000,"usedPercent":85}},"weekly":{{"resetsAtMs":{reset}000,"usedPercent":1}}}}}}"#
    ));
    assert!(check(SystemTime::now()).is_some());
    query(&format!(
        r#"{{"allowance":{{"weekly":{{"resetsAtMs":{reset}000,"usedPercent":1}}}}}}"#
    ));
    let s = status(&h);
    assert_eq!(row(&s, "meta.muse", "short")["source"], "cache");
    assert_eq!(row(&s, "meta.muse", "short")["held"], true);
    assert!(check(SystemTime::now() + Duration::from_secs(3601)).is_some());
    assert!(check(UNIX_EPOCH + Duration::from_secs(reset as u64)).is_none());
}

#[test]
fn status_preserves_partial_reading_fallback_reason_and_expired_reserve() {
    use wefton_contracts::usage_records::*;
    use wefton_usage_rules::read_parse::{NormalizedRead, NormalizedWindow};
    let h = PaceHarness::new("status-edge");
    register(&h, "xai.grok", "exit 3");
    let g = status(&h)["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["runtime"] == "xai.grok")
        .cloned()
        .unwrap();
    assert_eq!(g["reason"], "usage_field_not_known");
    let reserve = JsonValue::Object(BTreeMap::from([("xai.grok".into(), num(20))]));
    let pacing = JsonValue::Object(BTreeMap::from([(
        "reserve_percent_by_runtime".into(),
        reserve,
    )]));
    h.set_usage_policy(JsonValue::Object(BTreeMap::from([
        ("fallbackTurnsPerDay".into(), num(2)),
        ("pacing".into(), pacing),
    ])));
    let fb = status(&h);
    let grok_fb = row(&fb, "xai.grok", "");
    assert_eq!(
        (&grok_fb["mode"], &grok_fb["reason"]),
        (
            &serde_json::json!("fallback"),
            &serde_json::json!("usage_unreadable")
        )
    );
    let state = &h.set.state_inputs().unwrap().state;
    // The one name of the runtime's sign-in, as the writer and all
    // readers build it; no digest in the key.
    let opaque = wefton_contracts::usage_records::signin_source_binding("xai.grok");
    let ub = UsageBinding {
        project_id: PROJECT.into(),
        opaque_source_binding: opaque.clone(),
        runtime_or_route_id: "xai.grok".into(),
        pool_model_associations: vec![],
        configured: true,
        selected_at: UNIX_EPOCH,
        assigned_at: None,
        agent_id: None,
        current_turn: None,
        latest_admitted_turn_start: None,
        statuses: BTreeMap::new(),
    };
    let past = SystemTime::now() - Duration::from_secs(60);
    let win = |w: &str, u, r, t| NormalizedWindow {
        quota: QuotaIdentity {
            project_id: PROJECT.into(),
            runtime_or_route_id: "xai.grok".into(),
            opaque_source_id: opaque.clone(),
            pool: "default".into(),
            window: w.into(),
            model_scope: None,
        },
        used_percent: u,
        remaining_percent: r,
        reset_at_utc: t,
        reset_semantics: ResetSemantics::Unknown,
        basis: MeasurementBasis::Measured,
    };
    let read = NormalizedRead {
        windows: vec![
            win("short", Some(40.0), None, None),
            win("weekly", Some(95.0), Some(5.0), Some(past)),
        ],
        completeness: ReadingCompleteness::Complete,
        missing: vec![],
        reason: None,
        stage: None,
    };
    // Observed now: an older answer never wins over the failed attempts
    // above (recency), while the weekly reset stays expired via `past`.
    wefton_usage::read_state::record_read(
        &wefton_usage::read_state::read_state(state.clone()),
        &ub,
        &read,
        SystemTime::now(),
    )
    .unwrap();
    let s = status(&h);
    let partial = row(&s, "xai.grok", "short");
    assert_ne!(partial["source"], "unknown");
    assert!(partial["measured_at"].as_str().is_some() && partial["age_secs"].as_u64().is_some());
    assert_eq!(
        (
            &row(&s, "xai.grok", "weekly")["held"],
            &row(&s, "xai.grok", "weekly")["state"]
        ),
        (&serde_json::json!(false), &serde_json::json!("active"))
    );
}

#[test]
fn quotahold_fresh_usage_detects_exhaustion_without_cache() {
    let h = PaceHarness::new("fresh-exhausted");
    let reset = h.base_epoch_secs + 7200;
    let muse_script = |pct: u32| {
        format!(
            r#"test "$*" = 'usage --json' || exit 3
echo '{{"allowance":{{"window":{{"resetsAtMs":{reset}000,"usedPercent":5}},"weekly":{{"resetsAtMs":{reset}000,"usedPercent":{pct}}}}}}}'"#
        )
    };
    register(&h, "meta.muse", &muse_script(50));
    let pool = wefton_contracts::model_ids::SeatPool::new("meta.muse", None, None, None);
    let now = UNIX_EPOCH + Duration::from_secs(h.base_epoch_secs as u64);
    // Warm the cache with 50% used (not exhausted).
    assert_eq!(
        h.set
            .handles()
            .fresh_quota_exhausted(PROJECT, None, &pool, None, now)
            .unwrap(),
        None
    );
    // Drain externally to 100%; fresh_quota_exhausted must bypass the 50% cache.
    register(&h, "meta.muse", &muse_script(100));
    let later = now + Duration::from_secs(1);
    let hold = h
        .set
        .handles()
        .fresh_quota_exhausted(PROJECT, None, &pool, None, later)
        .unwrap()
        .expect("fresh 100% reading must report quota hold");
    assert_eq!(hold.runtime, "meta.muse");
    assert_eq!(
        hold.resets_at,
        Some(UNIX_EPOCH + Duration::from_secs(reset as u64))
    );
    // And before a start, the fresh exhausted reading blocks admission.
    assert!(
        h.set
            .handles()
            .quota_before_turn(PROJECT, ACTOR, &pool, false, later)
            .unwrap()
            .is_some(),
        "exhausted reading holds admission before start"
    );
}

#[test]
fn quotahold2_grok_plan_readings_ignore_cap_words_and_keep_the_reset() {
    for mode in ["unlimited", "off", "a-mode-the-vendor-just-added"] {
        let h = PaceHarness::new("qh2-grok-plan");
        let state = h.set.state_inputs().unwrap().state.clone();
        state
            .project_store(PROJECT)
            .unwrap()
            .update("agents", WORKER, None, &mut |row| {
                row.fields
                    .insert("runtimePluginId".into(), text("xai.grok"));
                Ok(Some(row.clone()))
            })
            .unwrap();
        let pool =
            wefton_contracts::model_ids::SeatPool::new("xai.grok", None, Some("grok-4.7"), None);
        let handles = h.set.handles();
        let payload = |percent, cents| {
            format!(
                r#"echo '{{"status":"ok","plan":"Premium","period":"weekly","usedPercent":{percent},"resetsAt":"2099-01-01T00:00:00Z","payAsYouGo":{{"mode":"{mode}","usedCents":{cents}}},"partialFailure":null}}'"#
            )
        };
        register(&h, "xai.grok", &payload(90, 0));
        let now = std::time::SystemTime::now();
        assert!(
            handles
                .fresh_quota_exhausted(PROJECT, Some(WORKER), &pool, None, now)
                .unwrap()
                .is_none()
        );
        register(&h, "xai.grok", &payload(100, 0));
        let end = wefton_foundation::runtime_time::parse_iso_time("2099-01-01T00:00:00Z");
        let fresh = handles
            .fresh_quota_exhausted(PROJECT, Some(WORKER), &pool, None, now)
            .unwrap()
            .unwrap();
        assert_eq!(fresh.resets_at, end, "{mode}");
        let admitted = handles
            .quota_before_turn(PROJECT, &format!("agent:{WORKER}"), &pool, false, now)
            .unwrap()
            .expect("100% must hold");
        assert!(admitted.exhausted, "{mode}: {admitted:?}");
        assert_eq!(admitted.resets_at, end, "{mode}");
        assert!(
            !admitted.hint.contains("allow_api_key_models"),
            "{mode}: {admitted:?}"
        );
        assert!(
            !handles
                .extra_plan_headroom(PROJECT, Some(WORKER), &pool, false, now)
                .unwrap()
        );
        h.set_usage_policy(JsonValue::Object(BTreeMap::from([(
            "extra_spend_cents".into(),
            JsonValue::Number(JsonNumber::Unsigned(250)),
        )])));
        assert_eq!(
            handles
                .extra_plan_headroom(PROJECT, Some(WORKER), &pool, true, now)
                .unwrap(),
            mode == "unlimited",
            "{mode}: a known mode and a vendor counter below the human's ceiling are both required"
        );
        if mode == "unlimited" {
            register(&h, "xai.grok", &payload(100, 250));
            assert!(
                !handles
                    .extra_plan_headroom(PROJECT, Some(WORKER), &pool, true, now)
                    .unwrap()
            );
            register(&h, "xai.grok", "exit 2");
            assert!(
                !handles
                    .extra_plan_headroom(PROJECT, Some(WORKER), &pool, true, now)
                    .unwrap()
            );
        }
    }
}

mod modelgroups;
mod review2;
mod round3;
mod usagecap;

#[test]
fn agentease_f099_warns_the_recorded_leader_once_before_hold() {
    let h = PaceHarness::new("near-limit");
    record_leader(&h);
    h.set_usage_policy(JsonValue::Object(
        [("fallbackTurnsPerDay".into(), num(1))].into(),
    ));
    std::fs::write(&h.source_bin, "#!/bin/sh\nexit 3\n").unwrap();
    h.queue_message("last", "last available turn");
    h.run_session_once(None).unwrap();
    let read = || {
        crate::harness::ext::run_wefton(
            h.dir.path(),
            &[
                "wait",
                "--project",
                PROJECT,
                "--actor",
                ACTOR,
                "--agent",
                LEADER,
                "--for",
                "message",
                "--since",
                "0",
                "--timeout",
                "1",
            ],
        )
    };
    let out = read();
    eprintln!("agentease near limit {} bytes", out.stdout.len());
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(
        said.contains("usage_turns_near_limit"),
        "{said} {} {:?}",
        out.stderr_str(),
        notices(&h)
    );
    assert!(
        notices(&h)
            .iter()
            .any(|m| m.contains("day beginning") && m.contains("讀不到用量") && m.contains("帳戶"))
    );
    h.queue_message("next", "past the limit");
    for _ in 0..2 {
        let error = h.run_session_once(None).unwrap_err();
        assert_eq!(error.details["reason"], text("turn_quota_held"));
    }
    assert_eq!(
        notices(&h)
            .iter()
            .filter(|s| s.contains("usage_turns_near_limit"))
            .count(),
        1
    );
}

#[test]
fn agentease_f099_finishes_a_stored_warning_when_the_leader_returns() {
    let h = PaceHarness::new("retry-warning");
    h.set_usage_policy(JsonValue::Object(
        [("fallbackTurnsPerDay".into(), num(1))].into(),
    ));
    std::fs::write(&h.source_bin, "#!/bin/sh\nexit 3\n").unwrap();
    h.queue_message("last", "one turn");
    h.run_session_once(None).unwrap();
    assert!(notices(&h).is_empty());
    record_leader(&h);
    h.queue_message("held", "now over the limit");
    for _ in 0..2 {
        let error = h.run_session_once(None).unwrap_err();
        assert_eq!(error.details["reason"], text("turn_quota_held"));
    }
    assert_eq!(
        notices(&h)
            .iter()
            .filter(|s| s.contains("usage_turns_near_limit"))
            .count(),
        1
    );
}

#[test]
fn agentease_f099_limit_cut_warns_each_leader_once() {
    let h = PaceHarness::new("cut-limit");
    record_leader(&h);
    let limit = |n| {
        h.set_usage_policy(JsonValue::Object(
            [("fallbackTurnsPerDay".into(), num(n))].into(),
        ))
    };
    limit(10);
    std::fs::write(&h.source_bin, "#!/bin/sh\nexit 3\n").unwrap();
    h.queue_message("one", "one turn");
    h.run_session_once(None).unwrap();
    limit(1);
    h.queue_message("next", "at the new limit");
    let store = h
        .set
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    for leader in [LEADER, WORKER_2, LEADER] {
        store
            .update("leader-record", PROJECT, None, &mut |row| {
                row.fields.insert("leaderId".into(), text(leader));
                Ok(Some(row.clone()))
            })
            .unwrap();
        let error = h.run_session_once(None).unwrap_err();
        assert_eq!(error.details["reason"], text("turn_quota_held"));
        let warnings = store
            .list("messages", &|row| {
                row.fields.get("to") == Some(&text(leader))
                    && format!("{:?}", row.fields.get("body")).contains("usage_turns_near_limit")
            })
            .unwrap();
        assert_eq!(warnings.len(), 1, "{leader}");
    }
}

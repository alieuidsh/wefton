//! What a typed failure does. A quota or rate kind sets the hold even
//! when no word says so, with the vendor's windows dating the quota end;
//! other kinds set none. A transport error's vendor words are read from
//! the transport-masked record only, never from the raw message, which
//! may quote the task.
#[allow(dead_code)]
#[path = "run_host_launch_support/mod.rs"]
mod run_host_launch_support;

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use run_host_launch_support::Store;
use wefton_contracts::turn_contract as tc;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

fn failed_turn(class: tc::FailureClass) -> tc::TurnResult {
    failed_turn_with_windows(class, Vec::new())
}

fn failed_turn_with_windows(
    class: tc::FailureClass,
    quota_windows: Vec<wefton_contracts::vendor_fault::QuotaWindowSample>,
) -> tc::TurnResult {
    tc::TurnResult {
        failure_class: Some(class),
        failure_detail: None,
        failure_retry_after_ms: None,
        quota_windows,
        refusals: Vec::new(),
        ok: false,
        status: tc::TurnStatus::Failed,
        reply: None,
        // Deliberately wordless: the kind alone must set the hold.
        reason: Some("failed".into()),
        turn_id: "turn-1".into(),
        runtime_session_id: "runtime-1".into(),
        request_message_ids: vec!["m1".into()],
        addressed_message_ids: Vec::new(),
        duration_ms: 7,
        exit_code: None,
        os_error_code: None,
        cleanup: tc::CleanupStatus::VerifiedStopped,
        usage: None,
    }
}

fn window(
    used_percent: f64,
    resets_at: Option<SystemTime>,
) -> wefton_contracts::vendor_fault::QuotaWindowSample {
    wefton_contracts::vendor_fault::QuotaWindowSample {
        limit_id: "codex".into(),
        window: "primary".into(),
        model_scope: None,
        used_percent: Some(used_percent),
        resets_at,
        observed_at: now(),
    }
}

fn now() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_700_000_000)
}

fn now_ms() -> u64 {
    1_700_000_000_000
}

fn load(store: &Store, pool: &str) -> Option<wefton_usage::runtime_holds::RuntimeHold> {
    wefton_usage::runtime_holds::load(
        store,
        &wefton_usage::runtime_holds::HoldKey::for_model(pool, None).unwrap(),
        now_ms(),
        &mut || Ok(()),
    )
    .unwrap()
}

fn side_window(
    model: &str,
    used_percent: f64,
    resets_at: Option<SystemTime>,
) -> wefton_contracts::vendor_fault::QuotaWindowSample {
    wefton_contracts::vendor_fault::QuotaWindowSample {
        limit_id: model.into(),
        window: "primary".into(),
        model_scope: Some(model.into()),
        used_percent: Some(used_percent),
        resets_at,
        observed_at: now(),
    }
}

fn load_at(
    store: &Store,
    pool: &str,
    group: &str,
) -> Option<wefton_usage::runtime_holds::RuntimeHold> {
    wefton_usage::runtime_holds::load(
        store,
        &wefton_usage::runtime_holds::HoldKey::new(pool, group).unwrap(),
        now_ms(),
        &mut || Ok(()),
    )
    .unwrap()
}

fn admitted(store: &Store, runtime: &str, model: Option<&str>) -> bool {
    wefton_sessions::runtime_pool_holds::admit(
        store,
        &wefton_contracts::model_ids::SeatPool::new(runtime, None, model, None),
        now_ms(),
        &mut || Ok(()),
    )
    .is_ok()
}

#[test]
fn rootfail_quota_refusal_keeps_independent_routes_open() {
    for runtime in ["pi.pi", "api.pi", "unverified.vendor"] {
        let store = Store::default();
        let a = wefton_contracts::model_ids::SeatPool::new(runtime, None, Some("route-a"), None);
        wefton_sessions::runtime_pool_holds::record_turn(
            &store,
            &a,
            now(),
            "turn-1",
            &Ok(failed_turn(tc::FailureClass::QuotaExhausted)),
            1,
            60_000,
            &mut || Ok(()),
        )
        .unwrap();
        assert!(!admitted(&store, runtime, Some("route-a")), "{runtime}");
        assert!(
            admitted(&store, runtime, Some("route-b")),
            "{runtime} closed route-b"
        );
        assert!(load_at(&store, runtime, "route-a").is_some());
    }
}

#[test]
fn rootfail_typed_quota_sets_hold_with_vendor_reset() {
    let store = Store::default();
    let reset = now() + Duration::from_secs(60);
    let result = Ok(failed_turn_with_windows(
        tc::FailureClass::QuotaExhausted,
        vec![window(100.0, Some(reset))],
    ));
    wefton_sessions::runtime_pool_holds::record_turn(
        &store,
        &wefton_contracts::model_ids::SeatPool::new("openai.codex", None, None, None),
        now(),
        "turn-1",
        &result,
        1,
        60_000,
        &mut || Ok(()),
    )
    .unwrap();
    match load(&store, "openai.codex").expect("hold is set").kind {
        wefton_usage::runtime_holds::HoldKind::Quota { reset_at } => {
            assert_eq!(reset_at, Some(now_ms() + 60_000));
        }
        kind => panic!("quota hold expected, got {kind:?}"),
    }
}

#[test]
fn rootfail_typed_quota_without_windows_sets_capped_hold() {
    let store = Store::default();
    let result = Ok(failed_turn(tc::FailureClass::QuotaExhausted));
    wefton_sessions::runtime_pool_holds::record_turn(
        &store,
        &wefton_contracts::model_ids::SeatPool::new("openai.codex", None, None, None),
        now(),
        "turn-1",
        &result,
        1,
        60_000,
        &mut || Ok(()),
    )
    .unwrap();
    match load(&store, "openai.codex").expect("hold is set").kind {
        wefton_usage::runtime_holds::HoldKind::Quota { reset_at } => {
            assert_eq!(
                reset_at,
                Some(now_ms() + wefton_session_rules::runtime_failure::QUOTA_HOLD_END_CAP_MS)
            );
        }
        kind => panic!("quota hold expected, got {kind:?}"),
    }
}

#[test]
fn rootfail_typed_rate_sets_hold_with_vendor_reset() {
    let store = Store::default();
    let mut turn = failed_turn(tc::FailureClass::RateLimited);
    turn.failure_retry_after_ms = Some(60_000);
    let result = Ok(turn);
    wefton_sessions::runtime_pool_holds::record_turn(
        &store,
        &wefton_contracts::model_ids::SeatPool::new("openai.codex", None, None, None),
        now(),
        "turn-1",
        &result,
        1,
        60_000,
        &mut || Ok(()),
    )
    .unwrap();
    match load(&store, "openai.codex").expect("hold is set").kind {
        wefton_usage::runtime_holds::HoldKind::Rate { retry_after, .. } => {
            assert_eq!(retry_after, Some(now_ms() + 60_000));
        }
        kind => panic!("rate hold expected, got {kind:?}"),
    }
}

#[test]
fn rootfail_typed_auth_sets_no_hold() {
    let store = Store::default();
    let result = Ok(failed_turn(tc::FailureClass::AuthFailed));
    let notice = wefton_sessions::runtime_pool_holds::record_turn(
        &store,
        &wefton_contracts::model_ids::SeatPool::new("openai.codex", None, None, None),
        now(),
        "turn-1",
        &result,
        1,
        60_000,
        &mut || Ok(()),
    )
    .unwrap();
    assert!(!notice);
    assert!(load(&store, "openai.codex").is_none());
}

/// The hold reads the transport-masked vendor words from the one record
/// key, never the raw message, which may quote the task.
#[test]
fn rootfail_vendor_diagnostic_prose_does_not_hold() {
    let store = Store::default();
    let error = WeftonError {
        code: ErrorCode::Unsupported,
        message: "agent returned an error for session/prompt".into(),
        details: [
            ("method".into(), JsonValue::String("session/prompt".into())),
            (
                "code".into(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::from_i64(-32001)),
            ),
            (
                "message".into(),
                JsonValue::String("quota reached for this key".into()),
            ),
            (
                wefton_contracts::vendor_fault::VENDOR_WORDS_DETAIL_KEY.into(),
                JsonValue::String("quota reached for this key".into()),
            ),
        ]
        .into_iter()
        .collect(),
    };
    let result: Result<tc::TurnResult, WeftonError> = Err(error);
    wefton_sessions::runtime_pool_holds::record_turn(
        &store,
        &wefton_contracts::model_ids::SeatPool::new("xai.grok", None, None, None),
        now(),
        "turn-1",
        &result,
        1,
        60_000,
        &mut || Ok(()),
    )
    .unwrap();
    assert!(load(&store, "xai.grok").is_none());
}

/// The same raw message without the masked key sets no hold: it may be
/// an echo of the task, which the transport did not confirm.
#[test]
fn rootfail_red_hold_ignores_unmasked_message() {
    let store = Store::default();
    let error = WeftonError {
        code: ErrorCode::Unsupported,
        message: "agent returned an error for session/prompt".into(),
        details: [
            ("method".into(), JsonValue::String("session/prompt".into())),
            (
                "code".into(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::from_i64(-32001)),
            ),
            (
                "message".into(),
                JsonValue::String("quota reached for this key".into()),
            ),
        ]
        .into_iter()
        .collect(),
    };
    let result: Result<tc::TurnResult, WeftonError> = Err(error);
    wefton_sessions::runtime_pool_holds::record_turn(
        &store,
        &wefton_contracts::model_ids::SeatPool::new("xai.grok", None, None, None),
        now(),
        "turn-1",
        &result,
        1,
        60_000,
        &mut || Ok(()),
    )
    .unwrap();
    assert!(load(&store, "xai.grok").is_none());
}

#[test]
fn rootfail_replayed_rate_failure_counts_the_turn_once() {
    let store = Store::default();
    let outcome = Ok(failed_turn(tc::FailureClass::RateLimited));
    for turn in ["first", "first", "second"] {
        wefton_sessions::runtime_pool_holds::record_turn(
            &store,
            &wefton_contracts::model_ids::SeatPool::new("openai.codex", None, None, None),
            now(),
            turn,
            &outcome,
            1,
            60_000,
            &mut || Ok(()),
        )
        .unwrap();
    }
    let hold = load(&store, "openai.codex").unwrap();
    assert!(matches!(
        hold.kind,
        wefton_usage::runtime_holds::HoldKind::Rate { attempt: 2, .. }
    ));
}

#[test]
fn rootfail_replayed_quota_does_not_undo_a_live_reading() {
    use wefton_usage::runtime_holds::{self, HoldKey};
    let store = Store::default();
    let outcome = Ok(failed_turn(tc::FailureClass::QuotaExhausted));
    let key = HoldKey::for_model("openai.codex", None).unwrap();
    let record = || {
        wefton_sessions::runtime_pool_holds::record_turn(
            &store,
            &wefton_contracts::model_ids::SeatPool::new("openai.codex", None, None, None),
            now(),
            "quota-turn",
            &outcome,
            1,
            60_000,
            &mut || Ok(()),
        )
        .unwrap()
    };
    record();
    assert!(
        runtime_holds::clear_after_reading(&store, &key.seat_pool(), now_ms() + 1, &mut || Ok(()))
            .unwrap()
    );
    record();
    assert!(load(&store, "openai.codex").is_none());
}

/// A side limit used up holds only its model: its own window at 100%
/// with the account at 10% writes the model's own group (the end waits
/// held, never FAILED), the account group stays free, and other Codex
/// models go on.
#[test]
fn rootfail_codex_side_limit_holds_only_that_model() {
    let store = Store::default();
    let reset = now() + Duration::from_secs(600);
    let result = Ok(failed_turn_with_windows(
        tc::FailureClass::QuotaExhausted,
        vec![
            window(10.0, Some(reset)),
            side_window("gpt-5.6-terra", 100.0, Some(reset)),
        ],
    ));
    let notice = wefton_sessions::runtime_pool_holds::record_turn(
        &store,
        &wefton_contracts::model_ids::SeatPool::new(
            "openai.codex",
            None,
            Some("gpt-5.6-terra"),
            None,
        ),
        now(),
        "turn-1",
        &result,
        1,
        60_000,
        &mut || Ok(()),
    )
    .unwrap();
    assert!(notice, "the end waits held and the leader is told");
    match load_at(&store, "openai.codex", "gpt-5.6-terra")
        .expect("side hold is set")
        .kind
    {
        wefton_usage::runtime_holds::HoldKind::Quota { reset_at } => {
            assert_eq!(reset_at, Some(now_ms() + 600_000));
        }
        kind => panic!("quota hold expected, got {kind:?}"),
    }
    assert!(
        load(&store, "openai.codex").is_none(),
        "the account group stays free"
    );
    assert!(
        !admitted(&store, "openai.codex", Some("gpt-5.6-terra")),
        "the side-limited model waits"
    );
    assert!(
        admitted(&store, "openai.codex", Some("gpt-5.6-mini")),
        "other Codex models go on"
    );
}

/// An account window used up holds every model at the default group.
#[test]
fn rootfail_codex_account_full_holds_every_model() {
    let store = Store::default();
    let reset = now() + Duration::from_secs(600);
    let result = Ok(failed_turn_with_windows(
        tc::FailureClass::QuotaExhausted,
        vec![window(100.0, Some(reset))],
    ));
    let notice = wefton_sessions::runtime_pool_holds::record_turn(
        &store,
        &wefton_contracts::model_ids::SeatPool::new(
            "openai.codex",
            None,
            Some("gpt-5.6-terra"),
            None,
        ),
        now(),
        "turn-1",
        &result,
        1,
        60_000,
        &mut || Ok(()),
    )
    .unwrap();
    assert!(notice, "the end waits held and the leader is told");
    assert!(
        load(&store, "openai.codex").is_some(),
        "account hold is set"
    );
    assert!(
        !admitted(&store, "openai.codex", Some("gpt-5.6-terra")),
        "the refused model waits"
    );
    assert!(
        !admitted(&store, "openai.codex", Some("gpt-5.6-mini")),
        "every other model waits too"
    );
}

/// Each kind of hold is freed by its own reading only: an account
/// reading with room frees the account hold and never the side hold;
/// the side window's own reading with room frees the side hold.
#[test]
fn rootfail_codex_holds_are_freed_only_by_their_own_reading() {
    use wefton_contracts::model_ids::SeatPool;
    use wefton_usage::runtime_holds::clear_after_reading;
    let store = Store::default();
    let reset = now() + Duration::from_secs(600);
    for (turn, model, windows) in [
        (
            "turn-side",
            "gpt-5.6-terra",
            vec![
                window(10.0, Some(reset)),
                side_window("gpt-5.6-terra", 100.0, Some(reset)),
            ],
        ),
        (
            "turn-account",
            "gpt-5.6-mini",
            vec![window(100.0, Some(reset))],
        ),
    ] {
        let result = Ok(failed_turn_with_windows(
            tc::FailureClass::QuotaExhausted,
            windows,
        ));
        wefton_sessions::runtime_pool_holds::record_turn(
            &store,
            &SeatPool::new("openai.codex", None, Some(model), None),
            now(),
            turn,
            &result,
            1,
            60_000,
            &mut || Ok(()),
        )
        .unwrap();
    }
    assert!(load(&store, "openai.codex").is_some());
    assert!(load_at(&store, "openai.codex", "gpt-5.6-terra").is_some());
    // An account reading with room frees the account hold; the side
    // hold stays, and its model still waits.
    assert!(
        clear_after_reading(
            &store,
            &SeatPool::new("openai.codex", None, None, None),
            now_ms() + 1,
            &mut || Ok(())
        )
        .unwrap()
    );
    assert!(load(&store, "openai.codex").is_none());
    assert!(
        load_at(&store, "openai.codex", "gpt-5.6-terra").is_some(),
        "an account reading never frees the side hold"
    );
    assert!(!admitted(&store, "openai.codex", Some("gpt-5.6-terra")));
    assert!(admitted(&store, "openai.codex", Some("gpt-5.6-mini")));
    // Its own window's reading with room frees the side hold.
    assert!(
        clear_after_reading(
            &store,
            &SeatPool::new("openai.codex", None, Some("gpt-5.6-terra"), None),
            now_ms() + 2,
            &mut || Ok(())
        )
        .unwrap()
    );
    assert!(load_at(&store, "openai.codex", "gpt-5.6-terra").is_none());
    assert!(admitted(&store, "openai.codex", Some("gpt-5.6-terra")));
}

#[test]
fn review_codex_distinct_reset_deadlines() {
    use wefton_sessions::runtime_pool_holds::{admit, record_turn};
    use wefton_usage::runtime_holds::deadline;
    let terra = wefton_contracts::model_ids::SeatPool::new(
        "openai.codex",
        None,
        Some("gpt-5.6-terra"),
        None,
    );
    let mini = terra.with_report(Some("gpt-5.6-mini"));
    for (account, model) in [(60, 3600), (3600, 60)] {
        let store = Store::default();
        let result = Ok(failed_turn_with_windows(
            tc::FailureClass::QuotaExhausted,
            vec![
                window(100.0, Some(now() + Duration::from_secs(account))),
                side_window(
                    "gpt-5.6-terra",
                    100.0,
                    Some(now() + Duration::from_secs(model)),
                ),
            ],
        ));
        record_turn(
            &store,
            &terra,
            now(),
            "turn-1",
            &result,
            1,
            60_000,
            &mut || Ok(()),
        )
        .unwrap();
        let check = |seat, elapsed| admit(&store, seat, now_ms() + elapsed, &mut || Ok(()));
        assert!(check(&mini, 0).is_err());
        assert!(check(&terra, 0).is_err());
        assert_eq!(
            load_at(&store, "openai.codex", "default")
                .as_ref()
                .and_then(deadline),
            Some(now_ms() + account * 1000)
        );
        assert_eq!(
            load_at(&store, "openai.codex", "gpt-5.6-terra")
                .as_ref()
                .and_then(deadline),
            Some(now_ms() + model * 1000)
        );
        if account < model {
            check(&mini, 61_000).expect("account reset must free mini");
        } else {
            assert!(check(&mini, 61_000).is_err());
        }
        assert!(check(&terra, 61_000).is_err());
        check(&terra, 3_600_000).unwrap();
        check(&mini, 3_600_000).unwrap();
    }
}

#[test]
fn codex_quota_batch_survives_interrupted_publication_and_clear() {
    use wefton_contracts::model_ids::SeatPool;
    use wefton_sessions::runtime_pool_holds::record_turn;
    use wefton_usage::runtime_holds::{self, HoldKey, deadline};
    let terra = SeatPool::new("openai.codex", None, Some("gpt-5.6-terra"), None);
    let account = HoldKey::new("openai.codex", "default").unwrap();
    let side = HoldKey::new("openai.codex", "gpt-5.6-terra").unwrap();
    let known = Some(now() + Duration::from_secs(3600));
    for (account_reset, side_reset, clear, keep) in [
        (None, known, &account, &side),
        (known, None, &side, &account),
    ] {
        let store = Store::default();
        let result = Ok(failed_turn_with_windows(
            tc::FailureClass::QuotaExhausted,
            vec![
                window(100.0, account_reset),
                side_window("gpt-5.6-terra", 100.0, side_reset),
            ],
        ));
        let record = |relay: &mut dyn FnMut() -> Result<(), WeftonError>| {
            record_turn(&store, &terra, now(), "turn-1", &result, 1, 60_000, relay)
        };
        let rows = || runtime_holds::peek_all(&store, now_ms()).unwrap();
        store.fail_insert_once("runtime-holds");
        assert_eq!(record(&mut || Ok(())).unwrap_err().code, ErrorCode::IoError);
        assert!(rows().is_empty());
        // Interrupt at the first relay after a write. A per-key commit
        // would leave only the first hold visible here.
        let interrupted = record(&mut || {
            if rows().is_empty() {
                return Ok(());
            }
            Err(WeftonError {
                code: ErrorCode::IoError,
                message: "relay stopped".into(),
                details: Default::default(),
            })
        });
        assert_eq!(interrupted.unwrap_err().code, ErrorCode::IoError);
        assert_eq!(rows().len(), 2);
        let end = |key| {
            runtime_holds::peek(&store, key, now_ms())
                .unwrap()
                .as_ref()
                .and_then(deadline)
        };
        assert_eq!(end(clear), Some(now_ms() + 300_000));
        assert_eq!(end(keep), Some(now_ms() + 3_600_000));
        assert!(record(&mut || Ok(())).unwrap());
        assert!(!record(&mut || Ok(())).unwrap());
        assert!(
            runtime_holds::clear(
                &store,
                &clear.seat_pool(),
                now_ms() + 1,
                "human:test",
                false,
                false,
                &mut || Ok(())
            )
            .unwrap()
        );
        record(&mut || Ok(())).unwrap();
        assert_eq!(end(clear), None);
        assert_eq!(end(keep), Some(now_ms() + 3_600_000));
        assert_eq!(rows().len(), 1);
    }
}

#[test]
fn codex_quota_fresh_model_replaces_only_this_turn_provisional_hold() {
    use wefton_usage::runtime_holds::{self, HoldKey, HoldKind, RuntimeHold};
    let account = HoldKey::new("openai.codex", "default").unwrap();
    let model = HoldKey::new("openai.codex", "gpt-5.6-terra").unwrap();
    for (source, keep_account) in [("this", false), ("earlier", true)] {
        let store = Store::default();
        let provisional = RuntimeHold {
            key: account.clone(),
            set_at: now_ms(),
            reason: "quota_provisional".into(),
            kind: HoldKind::Quota {
                reset_at: Some(now_ms() + 300_000),
            },
            notice_sent: false,
        };
        let publish = || {
            runtime_holds::set_from_turn(
                &store,
                provisional.clone(),
                "system",
                Some(source),
                &mut || Ok(()),
            )
        };
        assert!(publish().unwrap());
        let reading = RuntimeHold {
            key: model.clone(),
            set_at: now_ms() + 1,
            reason: "quota".into(),
            kind: HoldKind::Quota {
                reset_at: Some(now_ms() + 3_600_000),
            },
            notice_sent: false,
        };
        let reconcile = || {
            runtime_holds::set_batch(
                &store,
                vec![reading.clone()],
                "system",
                Some("this"),
                Some(&account),
                &mut || Ok(()),
            )
        };
        store.fail_insert_once("runtime-holds");
        assert!(reconcile().is_err());
        assert!(load(&store, "openai.codex").is_some());
        assert!(reconcile().unwrap());
        assert!(!publish().unwrap());
        assert!(!reconcile().unwrap());
        assert_eq!(load(&store, "openai.codex").is_some(), keep_account);
        assert_eq!(
            runtime_holds::peek(&store, &model, now_ms() + 1).unwrap(),
            Some(reading)
        );
    }
}

#[test]
fn codex_quota_named_account_covers_its_own_models_only() {
    use wefton_contracts::model_ids::SeatPool;
    use wefton_sessions::runtime_pool_holds::{admit, record_turn};
    use wefton_usage::runtime_holds::clear_after_reading;
    let store = Store::default();
    let terra = SeatPool::new("openai.codex", Some("first"), Some("gpt-5.6-terra"), None);
    let mini = terra.with_report(Some("gpt-5.6-mini"));
    let reset = Some(now() + Duration::from_secs(600));
    let result = Ok(failed_turn_with_windows(
        tc::FailureClass::QuotaExhausted,
        vec![
            window(100.0, reset),
            side_window("gpt-5.6-terra", 100.0, reset),
        ],
    ));
    record_turn(
        &store,
        &terra,
        now(),
        "turn-1",
        &result,
        1,
        60_000,
        &mut || Ok(()),
    )
    .unwrap();
    let check = |seat: &SeatPool| admit(&store, seat, now_ms() + 2, &mut || Ok(()));
    assert!(check(&mini).is_err());
    check(&terra.on_account("second")).unwrap();
    assert!(clear_after_reading(&store, &terra, now_ms() + 1, &mut || Ok(())).unwrap());
    assert!(load_at(&store, "openai.codex#first", "gpt-5.6-terra").is_none());
    assert!(check(&mini).is_err());
    assert!(check(&terra).is_err());
}

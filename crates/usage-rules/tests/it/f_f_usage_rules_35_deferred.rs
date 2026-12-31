//! ACCEPTANCE:
use std::time::UNIX_EPOCH;
use wefton_contracts::usage_check_records::{Language, UsageAlert, WindowReset};
use wefton_contracts::usage_records::{
    MeasurementBasis, QuotaIdentity, QuotaReading, ReadAttempt, ReadAttemptStatus,
    ReadingCompleteness, ReadingValidity, ResetSemantics, UsageBindingHealth, UsageSourceEvidence,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_usage_rules::present;
use wefton_usage_rules::read_parse::{ReadFailureReason, ReadStage};

fn assert_deferred(error: WeftonError, reason: &str) {
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "not supported in this release");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(reason.into()))
    );
    assert_eq!(
        error.details.get("message_zh_tw"),
        Some(&JsonValue::String("此版本不支援".into()))
    );
}

fn zone() -> present::DisplayZone {
    present::DisplayZone {
        name: "UTC".into(),
        source: present::ZoneSource::UtcFallback,
        offset_minutes: Some(0),
    }
}

fn quota() -> QuotaIdentity {
    QuotaIdentity {
        project_id: "p".into(),
        runtime_or_route_id: "r".into(),
        opaque_source_id: "s".into(),
        pool: "pool".into(),
        window: "w".into(),
        model_scope: None,
    }
}

fn reading() -> QuotaReading {
    let now = UNIX_EPOCH;
    QuotaReading {
        quota: quota(),
        record_id: "read".into(),
        sequence: 1,
        observed_at_utc: now,
        used_percent: Some(25.0),
        remaining_percent: Some(75.0),
        reset_at_utc: Some(now),
        reset_semantics: ResetSemantics::FixedReset,
        quota_episode_id: "episode".into(),
        source_evidence: UsageSourceEvidence {
            source_id: "s".into(),
            source_version: None,
            runtime_version: None,
            probed_at: None,
            evidence_refs: vec![],
        },
        basis: Some(MeasurementBasis::Measured),
        completeness: ReadingCompleteness::Complete,
        validity: ReadingValidity::Valid,
        reason: None,
        history_incomplete: false,
    }
}

fn health() -> UsageBindingHealth {
    UsageBindingHealth {
        project_id: "p".into(),
        opaque_source_binding: "s".into(),
        latest_attempt: ReadAttempt {
            attempt_id: "attempt".into(),
            observed_at_utc: UNIX_EPOCH,
            status: ReadAttemptStatus::Failed,
            reason: Some("timeout".into()),
        },
        last_success_at: None,
        failure_episode_id: None,
    }
}

fn alert() -> UsageAlert {
    UsageAlert {
        runtime: "r".into(),
        pool: "pool".into(),
        window: "w".into(),
        step: 25,
        used_percent: 25.0,
        remaining_percent: 75.0,
        resets_at: UNIX_EPOCH,
        critical: false,
        skipped: vec![],
    }
}

fn reset() -> WindowReset {
    WindowReset {
        runtime: "r".into(),
        pool: "pool".into(),
        window: "w".into(),
        resets_at: UNIX_EPOCH,
    }
}

#[test]
fn display_zone_setting_key_is_stable() {
    // The --zone flag works now; the setting key stays a
    // stable contract for future settings wiring.
    let key = present::display_zone_setting_key().expect("setting key must resolve");
    assert_eq!(key, "display_zone");
}

#[test]
fn resolve_display_zone_accepts_utc_and_offsets() {
    // UTC (any case) and fixed +HH:MM/-HH:MM offsets work.
    let utc = present::resolve_display_zone(Some("UTC"), None, None).expect("UTC must parse");
    assert_eq!(utc.name, "UTC");
    assert_eq!(utc.source, present::ZoneSource::Flag);
    assert_eq!(utc.offset_minutes, None);
    let lower = present::resolve_display_zone(None, Some("utc"), None).expect("utc must parse");
    assert_eq!(lower.source, present::ZoneSource::Setting);
    assert_eq!(lower.offset_minutes, None);
    let plus =
        present::resolve_display_zone(Some("+08:00"), None, None).expect("+08:00 must parse");
    assert_eq!(plus.name, "+08:00");
    assert_eq!(plus.offset_minutes, Some(480));
    let minus =
        present::resolve_display_zone(None, None, Some("-05:30")).expect("-05:30 must parse");
    assert_eq!(minus.source, present::ZoneSource::Host);
    assert_eq!(minus.offset_minutes, Some(-330));
    let fallback = present::resolve_display_zone(None, None, None).expect("fallback must resolve");
    assert_eq!(fallback.name, "UTC");
    assert_eq!(fallback.source, present::ZoneSource::UtcFallback);
    // Flag wins over setting and host.
    let flag = present::resolve_display_zone(Some("+08:00"), Some("UTC"), Some("-05:30"))
        .expect("flag must win");
    assert_eq!(flag.offset_minutes, Some(480));
}

#[test]
fn resolve_display_zone_rejects_other_values() {
    // Anything else is a precise usage_error naming UTC and +HH:MM.
    for raw in [
        "Mars",
        "Asia/Taipei",
        "+8:00",
        "+24:00",
        "+08:60",
        "",
        "UTC+8",
    ] {
        let error = present::resolve_display_zone(Some(raw), None, None).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput, "zone {raw}");
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("usage_error".into())),
            "zone {raw}"
        );
        assert!(
            error.message.contains("UTC") && error.message.contains("+HH:MM"),
            "the diagnostic must name the accepted forms in English: {}",
            error.message
        );
        assert!(
            error.message.contains("固定偏移"),
            "the diagnostic must name the accepted forms in zh-TW: {}",
            error.message
        );
    }
}

#[test]
fn resolve_display_zone_never_reflects_supplied_value() {
    // A credential supplied accidentally as the zone
    // must not appear in the diagnostic (PROJECT-RULES engineer 9).
    let marker = "SYNTHETIC-ZONE-MARKER-7f3a9c1d4e5b";
    let error = present::resolve_display_zone(Some(marker), None, None).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(
        !error.message.contains(marker),
        "the diagnostic must not echo the supplied zone: {}",
        error.message
    );
    for value in error.details.values() {
        if let JsonValue::String(text) = value {
            assert!(
                !text.contains(marker),
                "error details must not echo the supplied zone: {text}"
            );
        }
    }
}

#[test]
fn deferred_quota_row_line() {
    // Quota_row_line is implemented (bilingual, both values).
    let line = present::quota_row_line("label", &reading(), UNIX_EPOCH, &zone())
        .expect("quota row line must render");
    assert!(line.contains("pool=pool"), "{line}");
    assert!(line.contains("window=w"), "{line}");
    assert!(line.contains("25.0%"), "{line}");
    assert!(line.contains("75.0%"), "{line}");
    assert!(line.contains("已用"), "{line}");
    assert!(line.contains("剩餘"), "{line}");
    assert!(line.contains("usage_quota_reading_ready"), "{line}");
}

#[test]
fn deferred_status_line() {
    // Status_line is implemented (bilingual, both languages).
    let line = present::status_line("r", &health(), 0, 0, &zone(), Language::En)
        .expect("status line must render");
    assert!(line.contains("last attempt failed"), "{line}");
    assert!(line.contains("最後嘗試"), "{line}");
    assert!(line.contains("usage_status_line_ready"), "{line}");
}

#[test]
fn deferred_read_failure_line() {
    let error = present::read_failure_line(
        "label",
        ReadFailureReason::Timeout,
        ReadStage::Query,
        None,
        None,
        &zone(),
        Language::En,
    )
    .unwrap_err();
    assert_deferred(error, "usage_read_failure_line_not_in_first_release");
}

#[test]
fn deferred_usage_reason_text() {
    let error = present::usage_reason_text("timeout", Language::En).unwrap_err();
    assert_deferred(error, "usage_reason_text_not_in_first_release");
}

#[test]
fn usage_reason_text_for_new_reasons_is_bilingual() {
    // Every new
    // reason has EN + zh-TW text; unknown codes still refuse with the
    // deferred reason.
    for reason in [
        "wefton_does_not_capture_tokens_yet",
        "runtime_did_not_report_tokens",
        "usage_turns_ledger_unreadable",
        "usage_token_reasons_mixed",
    ] {
        let english = present::usage_reason_text(reason, Language::En)
            .unwrap_or_else(|error| panic!("{reason} must render: {error:?}"));
        let chinese = present::usage_reason_text(reason, Language::ZhTw)
            .unwrap_or_else(|error| panic!("{reason} must render: {error:?}"));
        assert!(
            english.contains(reason),
            "the EN line must carry the stable code: {english}"
        );
        assert!(
            chinese.contains(reason),
            "the zh-TW line must carry the stable code: {chinese}"
        );
        assert_ne!(english, chinese, "the two languages must differ: {reason}");
    }
    let token_en =
        present::usage_reason_text("wefton_does_not_capture_tokens_yet", Language::En).unwrap();
    assert!(token_en.contains("Wefton"), "{token_en}");
    let turns_zh =
        present::usage_reason_text("usage_turns_ledger_unreadable", Language::ZhTw).unwrap();
    assert!(turns_zh.contains("回合帳本"), "{turns_zh}");
}

#[test]
fn digest_rows_text_shows_turns_and_token_reasons() {
    // The text renderer prints turns and per-field token
    // reasons in both languages.
    use std::collections::BTreeMap;
    let row = JsonValue::Object(BTreeMap::from([
        ("runtime".into(), JsonValue::String("openai.codex".into())),
        ("pool".into(), JsonValue::String("pool".into())),
        ("window".into(), JsonValue::String("weekly".into())),
        ("used_percent".into(), JsonValue::Null),
        ("remaining_percent".into(), JsonValue::Null),
        ("reset_at_utc".into(), JsonValue::Null),
        (
            "measured_at".into(),
            JsonValue::String("2026-01-01T00:00:00.000Z".into()),
        ),
        ("source".into(), JsonValue::String("unknown".into())),
        (
            "reason".into(),
            JsonValue::String("usage_field_not_known".into()),
        ),
        (
            "turns".into(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(2)),
        ),
        ("input_tokens".into(), JsonValue::Null),
        (
            "input_tokens_reason".into(),
            JsonValue::String("wefton_does_not_capture_tokens_yet".into()),
        ),
        ("output_tokens".into(), JsonValue::Null),
        (
            "output_tokens_reason".into(),
            JsonValue::String("wefton_does_not_capture_tokens_yet".into()),
        ),
        ("total_tokens".into(), JsonValue::Null),
        (
            "total_tokens_reason".into(),
            JsonValue::String("wefton_does_not_capture_tokens_yet".into()),
        ),
    ]));
    let status = JsonValue::Object(BTreeMap::from([
        (
            "checked_at".into(),
            JsonValue::String("2026-01-01T00:00:00.000Z".into()),
        ),
        ("rows".into(), JsonValue::Array(vec![row])),
    ]));
    let zone = present::resolve_display_zone(Some("+08:00"), None, None).expect("+08:00");
    let line = present::digest_rows_text(&status, &zone);
    assert!(line.contains("turns=2"), "{line}");
    assert!(line.contains("回合=2"), "{line}");
    assert!(
        line.contains("input_tokens=not known (reason: wefton_does_not_capture_tokens_yet)"),
        "{line}"
    );
    assert!(
        line.contains("輸入詞元=不知道（原因：wefton_does_not_capture_tokens_yet）"),
        "{line}"
    );
    assert!(line.contains("2026-01-01 08:00 +08:00"), "{line}");
    assert!(
        !line.contains("2026-01-01T") && !line.contains(".000Z"),
        "no raw UTC instant may leak into text: {line}"
    );
}

#[test]
fn deferred_alert_text() {
    let error = present::alert_text(&alert(), "label", &zone(), Language::En).unwrap_err();
    assert_deferred(error, "usage_alert_text_not_in_first_release");
}

#[test]
fn deferred_reset_text() {
    let error = present::reset_text(&reset(), "label", &zone(), Language::En).unwrap_err();
    assert_deferred(error, "usage_reset_text_not_in_first_release");
}

#[test]
fn deferred_scope_note() {
    let error = present::scope_note(&alert(), &[]).unwrap_err();
    assert_deferred(error, "usage_scope_note_not_in_first_release");
}

#[test]
fn deferred_countdown_text() {
    let error =
        present::countdown_text("label", &reading(), 1, None, &zone(), Language::En).unwrap_err();
    assert_deferred(error, "usage_countdown_text_not_in_first_release");
}

#[test]
fn deferred_usage_notice_line() {
    // Usage_notice_line scrubs and bounds notice text.
    let line = present::usage_notice_line("notice\nline").expect("notice line must render");
    assert_eq!(line, "notice line");
}

#[test]
fn deferred_health_notice_text() {
    let error = present::health_notice_text("s", ReadFailureReason::Timeout, false, Language::En)
        .unwrap_err();
    assert_deferred(error, "usage_health_notice_text_not_in_first_release");
}

#[test]
fn deferred_digest_actor_refused_text() {
    let error = present::digest_actor_refused_text(Language::En).unwrap_err();
    assert_deferred(error, "usage_digest_actor_text_not_in_first_release");
}

#[test]
fn deferred_digest_invalid_input_text() {
    let error = present::digest_invalid_input_text("detail", Language::En).unwrap_err();
    assert_deferred(error, "usage_digest_input_text_not_in_first_release");
}

//! Every `Sec` refusal of `policy_limits` speaks Traditional Chinese.
//!
//! `Sec::err` builds every message of this class as
//! `policy.limits.{section}.{key} {what}`; the locale table holds one full
//! pattern per `what` shape. One battery walks every section key with a
//! refused value through the real validator and the real localizer, and the
//! same test walks every locale entry of the class: a refusal without a
//! translation fails, and a translation without a refusal fails.

use std::collections::BTreeMap;
use wefton_foundation::core_error::{JsonNumber, JsonValue, WeftonError};

const OTHER: &str = include_str!("../../../../assets/locales/text/other.json");

/// One refused value: the section, the dotted key path inside it, the bad
/// leaf, the exact English refusal, and either the exact Chinese form with
/// the locale key that serves it, or a bilingual message that needs none.
struct Row {
    section: String,
    path: Vec<String>,
    bad: JsonValue,
    en: String,
    zh: Option<String>,
    entry: Option<&'static str>,
    /// A whole limits document, for the one row whose refusal needs two
    /// keys at once.
    full: Option<JsonValue>,
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn int(value: i64) -> JsonValue {
    JsonValue::Number(JsonNumber::Signed(value))
}

fn map(pairs: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(
        pairs
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect(),
    )
}

fn owned(path: &[&str]) -> Vec<String> {
    path.iter().map(ToString::to_string).collect()
}

fn has_chinese(text: &str) -> bool {
    text.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
}

fn doc(section: &str, path: &[String], bad: JsonValue) -> JsonValue {
    let mut leaf = bad;
    for key in path.iter().rev() {
        leaf = map(vec![(key.as_str(), leaf)]);
    }
    map(vec![(section, leaf)])
}

fn refused_of(row: &Row) -> WeftonError {
    let document = row
        .full
        .clone()
        .unwrap_or_else(|| doc(&row.section, &row.path, row.bad.clone()));
    match wefton_policy_rules::policy_limits::validate_limits(&document) {
        Ok(value) => panic!("{} {:?} was accepted: {value:?}", row.section, row.path),
        Err(error) => error,
    }
}

fn reason_of(error: &WeftonError) -> &str {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => reason.as_str(),
        _ => "",
    }
}

fn sentence(section: &str, path: &[&str], what: &str) -> String {
    format!("policy.limits.{section}.{} {what}", path.join("."))
}

fn known(section: &str, path: &[&str]) -> Row {
    Row {
        section: section.to_string(),
        path: owned(path),
        bad: int(1),
        en: sentence(section, path, "is not a known setting"),
        zh: Some(sentence(section, path, "不是已知的設定")),
        entry: Some("-#policy_limits_sec_is_not"),
        full: None,
    }
}

fn ranged(section: &str, path: &[&str], lo: i64, hi: i64) -> Row {
    Row {
        section: section.to_string(),
        path: owned(path),
        bad: text("zzz"),
        en: sentence(
            section,
            path,
            &format!("must be a whole number from {lo} to {hi}"),
        ),
        zh: Some(sentence(
            section,
            path,
            &format!("必須是 {lo} 到 {hi} 的整數"),
        )),
        entry: Some("-#policy_limits_sec_must_be_a_whole_number_from"),
        full: None,
    }
}

fn flag(section: &str, path: &[&str]) -> Row {
    Row {
        section: section.to_string(),
        path: owned(path),
        bad: text("zzz"),
        en: sentence(section, path, "must be true or false"),
        zh: Some(sentence(section, path, "必須是 true 或 false")),
        entry: Some("-#policy_limits_sec_must_be_true_or_false"),
        full: None,
    }
}

fn choice(section: &str, path: &[&str], list: &[&str]) -> Row {
    let list = list.join(", ");
    Row {
        section: section.to_string(),
        path: owned(path),
        bad: text("zzz"),
        en: sentence(section, path, &format!("must be one of {list}")),
        zh: Some(sentence(section, path, &format!("必須是 {list} 其中之一"))),
        entry: Some("-#policy_limits_sec_must_be_one_of"),
        full: None,
    }
}

fn shaped(section: &str, path: &[&str], what: &str, zh: &str, entry: &'static str) -> Row {
    Row {
        section: section.to_string(),
        path: owned(path),
        bad: text("zzz"),
        en: sentence(section, path, what),
        zh: Some(sentence(section, path, zh)),
        entry: Some(entry),
        full: None,
    }
}

fn bilingual(section: &str, path: &[&str], bad: JsonValue, en: String) -> Row {
    assert!(has_chinese(&en), "not bilingual: {en}");
    Row {
        section: section.to_string(),
        path: owned(path),
        bad,
        en,
        zh: None,
        entry: None,
        full: None,
    }
}

fn rows() -> Vec<Row> {
    // tokensave: an unknown key, and every choice.
    let mut rows = vec![
        known("tokensave", &["zzz"]),
        choice("tokensave", &["cost_scoring"], &["enabled", "disabled"]),
        choice("tokensave", &["prefix_guard"], &["enforce", "warn", "off"]),
        choice("tokensave", &["pruning"], &["off", "role-scoped"]),
        // project_env: a bad value and an unknown key refuse the same way.
        ranged("project_env", &["max_bases"], 1, 8),
        Row {
            section: "project_env".to_string(),
            path: owned(&["zzz"]),
            bad: int(1),
            en: "policy.limits.project_env.max_bases must be a whole number from 1 to 8".into(),
            zh: Some("policy.limits.project_env.max_bases 必須是 1 到 8 的整數".into()),
            entry: Some("-#policy_limits_sec_must_be_a_whole_number_from"),
            full: None,
        },
        // audit.
        known("audit", &["zzz"]),
        shaped(
            "audit",
            &["max_segment_bytes"],
            "must be a non-negative whole number (0 disables sealing)",
            "必須是非負整數（0 表示停用封緘）",
            "-#policy_limits_sec_must_be_non_negative",
        ),
        // retry has no known-keys check; every bound refuses.
        ranged("retry", &["maxAttempts"], 1, 10),
        ranged("retry", &["baseDelayMs"], 1, 60_000),
        ranged("retry", &["maxDelayMs"], 1, 600_000),
        ranged("retry", &["max_reset_wait_minutes"], 1, 10_080),
        // timeouts.
        known("timeouts", &["zzz"]),
    ];
    for key in ["idleMs", "toolMaxMs", "totalMs", "firstEventMs"] {
        rows.push(ranged("timeouts", &[key], 1000, 86_400_000));
    }
    // steer (`enabled` refuses through a full message of its own).
    rows.push(ranged("steer", &["burst"], 1, 100));
    rows.push(ranged("steer", &["refillPerMinute"], 0, 600));
    rows.push(ranged("steer", &["maxPerTurn"], 1, 10_000));
    // runner.
    rows.push(known("runner", &["zzz"]));
    for (key, max) in [
        ("maxConcurrent", 100),
        ("maxStartsPerRound", 100),
        ("stallMs", 86_400_000),
        ("stallKillGraceMs", 10_000),
        ("alert_first_minutes", 1440),
        ("alert_repeat_cap_minutes", 1440),
        ("maxConsecutiveFailures", 100),
        ("maxConsecutiveRuntimeBusy", 1000),
        ("rate_limit_backoff_max_minutes", 1440),
        ("maxMessageFailures", 20),
        ("max_restarts", 100),
        ("restart_window_seconds", 86_400),
    ] {
        rows.push(ranged("runner", &[key], 1, max));
    }
    for key in ["paused", "stay_resident", "auto_start"] {
        rows.push(flag("runner", &[key]));
    }
    rows.push(ranged("runner", &["stall_kill_minutes"], 0, 1440));
    rows.push(ranged("runner", &["stall_busy_kill_minutes"], 0, 1440));
    rows.push(ranged("runner", &["idle_exit_minutes"], 1, 1440));
    rows.push(ranged("runner", &["memory_floor_mb"], 0, 1_048_576));
    // review.
    rows.push(known("review", &["zzz"]));
    rows.push(flag("review", &["automatic"]));
    rows.push(flag("review", &["rerun_failed_once"]));
    rows.push(choice(
        "review",
        &["blocks_after_first"],
        &["all", "serious"],
    ));
    rows.push(choice(
        "review",
        &["diversity"],
        &["prefer", "require", "auto", "off", "runtime", "model"],
    ));
    rows.push(shaped(
        "review",
        &["copy_max_bytes"],
        "must be a positive safe integer",
        "必須是正的安全整數",
        "-#policy_limits_sec_must_be_a_positive_safe_integer",
    ));
    rows.push(Row {
        section: "review".to_string(),
        path: owned(&["start_retry_s"]),
        bad: int(0),
        en: "policy.limits.review.start_retry_s must be a whole number from 1 to 3600".into(),
        zh: Some("policy.limits.review.start_retry_s 必須是 1 到 3600 的整數".into()),
        entry: Some("-#policy_limits_sec_must_be_a_whole_number_from"),
        full: None,
    });
    rows.push(ranged("review", &["max_rework_rounds"], 0, 20));
    rows.push(ranged("review", &["unavailable_alert_threshold"], 1, 20));
    rows.push(ranged("review", &["consumption_reminder_minutes"], 1, 15));
    // maintenance.
    rows.push(known("maintenance", &["zzz"]));
    rows.push(ranged("maintenance", &["interval_hours"], 0, 720));
    rows.push(ranged("maintenance", &["reprobe_hours"], 1, 720));
    rows.push(choice("maintenance", &["models"], &["dry", "apply"]));
    // library.
    rows.push(known("library", &["zzz"]));
    rows.push(ranged("library", &["model_turns_per_run"], 0, 1000));
    // retention.
    rows.push(known("retention", &["zzz"]));
    rows.push(flag("retention", &["auto"]));
    for (key, hi) in [
        ("keep_image_tags", 100),
        ("orphan_volume_days", 3650),
        ("run_log_days", 3650),
        ("temp_days", 3650),
        ("cache_days", 3650),
    ] {
        rows.push(ranged("retention", &[key], 1, hi));
    }
    for key in ["disk_warn_percent", "disk_floor_percent"] {
        rows.push(shaped(
            "retention",
            &[key],
            "must be a finite number greater than 0 and less than 100",
            "必須是大於 0 且小於 100 的有限數值",
            "-#policy_limits_sec_must_be_finite_less_than_100",
        ));
    }
    for key in [
        "disk_warn_gb",
        "disk_floor_gb",
        "build_cache_project_gb",
        "build_cache_total_gb",
    ] {
        rows.push(shaped(
            "retention",
            &[key],
            "must be a finite number greater than 0",
            "必須是大於 0 的有限數值",
            "-#policy_limits_sec_must_be_finite_greater_than_0",
        ));
    }
    for key in [
        "messages_days",
        "tasks_days",
        "approvals_days",
        "sessions_days",
        "skills_days",
        "mcp_servers_days",
        "agent_cache_days",
        "agent_cache_max_mb",
        "image_unused_days",
        "keep_previous_days",
        "worktree_days",
        "reports_days",
        "reports_max_mb",
        "review_copies_retained_days",
        "review_copies_retained_max_mb",
    ] {
        rows.push(ranged("retention", &[key], 1, 36_500));
    }
    rows.push(ranged("retention", &["check_hours"], 1, 720));
    rows.push(ranged("retention", &["message_archive_hours"], 1, 720));
    rows.push(ranged(
        "retention",
        &["build_cache_project_entries"],
        1,
        i64::MAX,
    ));
    rows.push(shaped(
        "retention",
        &["audit_segments_days"],
        "must be null or a whole number from 1 to 36500",
        "必須是 null 或 1 到 36500 的整數",
        "-#policy_limits_sec_must_be_null_or_whole_number",
    ));
    // usage.
    rows.push(known("usage", &["zzz"]));
    rows.push(shaped(
        "usage",
        &["block_on_exhausted"],
        "must be a boolean",
        "必須是布林值",
        "-#policy_limits_sec_must_be_a_boolean",
    ));
    rows.push(ranged("usage", &["check_minutes"], 0, 1440));
    rows.push(ranged("usage", &["step_percent"], 1, 50));
    rows.push(ranged("usage", &["weekly_step_percent"], 1, 50));
    rows.push(ranged("usage", &["reset_countdown_hours"], 0, 48));
    rows.push(ranged(
        "usage",
        &["fallbackTurnsPerDay"],
        1,
        9_007_199_254_740_991,
    ));
    rows.push(ranged(
        "usage",
        &["fallback_turns_per_day"],
        1,
        9_007_199_254_740_991,
    ));
    rows.push(Row {
        section: "usage".to_string(),
        path: owned(&["fallbackTurnsPerDay"]),
        bad: JsonValue::Null,
        en: "policy.limits.usage.fallbackTurnsPerDay conflicts with fallback_turns_per_day / 與 fallback_turns_per_day 衝突".into(),
        zh: None,
        entry: None,
        full: Some(map(vec![(
            "usage",
            map(vec![
                ("fallbackTurnsPerDay", int(5)),
                ("fallback_turns_per_day", int(6)),
            ]),
        )])),
    });
    rows.push(bilingual(
        "usage",
        &["display_zone"],
        text(""),
        "policy.limits.usage.display_zone must be a non-empty string / 必須為非空字串".into(),
    ));
    rows.push(shaped(
        "usage",
        &["runtimes"],
        "must be a list of plugin ids",
        "必須是外掛 ID 清單",
        "-#policy_limits_sec_must_be_a_list_of_plugin_ids",
    ));
    rows.push(known("usage", &["pacing", "zzz"]));
    rows.push(bilingual(
        "usage",
        &["pacing", "enabled"],
        text("zzz"),
        "policy.limits.usage.pacing.enabled must be a boolean / 必須為布林值".into(),
    ));
    rows.push(bilingual(
        "usage",
        &["pacing", "reserve_percent_by_runtime"],
        text("zzz"),
        "policy.limits.usage.pacing.reserve_percent_by_runtime must be an object / 必須為物件"
            .into(),
    ));
    rows.push(bilingual(
        "usage",
        &["pacing", "reserve_percent_by_runtime"],
        map(vec![("!!", int(50))]),
        "policy.limits.usage.pacing.reserve_percent_by_runtime runtime key is invalid / 執行環境鍵無效".into(),
    ));
    rows.push(bilingual(
        "usage",
        &["pacing", "reserve_percent_by_runtime"],
        map(vec![("meta.muse", int(101))]),
        "policy.limits.usage.pacing.reserve_percent_by_runtime must be a whole number from 0 to 100 / 必須為 0 至 100 的整數".into(),
    ));
    rows.push(known("usage", &["idle_reminder", "zzz"]));
    rows.push(flag("usage", &["idle_reminder", "enabled"]));
    rows.push(ranged("usage", &["idle_reminder", "idle_hours"], 1, 8760));
    rows.push(ranged("usage", &["idle_reminder", "repeat_hours"], 1, 8760));
    rows.push(ranged(
        "usage",
        &["idle_reminder", "min_remaining_percent"],
        0,
        100,
    ));
    rows.push(shaped(
        "usage",
        &["idle_reminder", "runtimes"],
        "must be null or a list of plugin ids",
        "必須是 null 或外掛 ID 清單",
        "-#policy_limits_sec_must_be_null_or_plugin_list",
    ));
    rows.push(shaped(
        "usage",
        &["idle_reminder", "notify"],
        "must be a list containing leader",
        "必須是包含 leader 的清單",
        "-#policy_limits_sec_must_be_a_list_containing_leader",
    ));
    // images.
    rows.push(known("images", &["zzz"]));
    rows.push(choice(
        "images",
        &["update_policy"],
        &["auto", "manual", "notify"],
    ));
    rows.push(flag("images", &["auto_update_with_project_env"]));
    rows.push(ranged("images", &["check_hours"], 0, 720));
    rows.push(ranged("images", &["lease_minutes"], 5, 720));
    rows.push(shaped(
        "images",
        &["watch"],
        "must be an object",
        "必須是物件",
        "-#policy_limits_sec_must_be_an_object",
    ));
    // memory and disk refuse bilingually, through the same `Sec::err`.
    rows.push(bilingual(
        "memory",
        &["worker"],
        text("zzz"),
        "policy.limits.memory.worker must look like 512m or 6g (256m to 32g) / 必須是如 512m 或 6g 的格式（256m 至 32g）".into(),
    ));
    rows.push(bilingual(
        "memory",
        &["reviewer"],
        text("zzz"),
        "policy.limits.memory.reviewer must look like 512m or 6g (256m to 32g) / 必須是如 512m 或 6g 的格式（256m 至 32g）".into(),
    ));
    rows.push(bilingual(
        "disk",
        &["worker"],
        text("zzz"),
        "policy.limits.disk.worker must look like 8g (1g to 1024g) / 必須是如 8g 的格式（1g 至 1024g）".into(),
    ));
    rows.push(bilingual(
        "disk",
        &["reviewer"],
        text("zzz"),
        "policy.limits.disk.reviewer must look like 8g (1g to 1024g) / 必須是如 8g 的格式（1g 至 1024g）".into(),
    ));
    rows
}

#[test]
fn section_refusals_and_their_translations_cover_each_other() {
    use wefton_cli::cli_output::Language;
    use wefton_cli::text_table::localize_lang;

    let rows = rows();
    assert!(!rows.is_empty(), "the battery is empty");
    // Every refusal of the class has a translation.
    for row in &rows {
        let error = refused_of(row);
        assert_eq!(error.message, row.en, "{} {:?}", row.section, row.path);
        let shown = localize_lang(Language::ZhTw, reason_of(&error), &error.message);
        match &row.zh {
            Some(expected) => assert_eq!(
                shown.as_ref(),
                expected,
                "{} {:?} in zh-TW",
                row.section,
                row.path
            ),
            None => assert!(
                has_chinese(&shown),
                "{} {:?} has no Chinese: {shown}",
                row.section,
                row.path
            ),
        }
    }

    // Every translation of the class serves a refusal, and the dead
    // suffix fragments are gone.
    let table: BTreeMap<String, BTreeMap<String, String>> =
        serde_json::from_str(OTHER).expect("other.json parses");
    let en = &table["en"];
    let zh = &table["zh-TW"];
    let mut uncovered: Vec<&String> = en
        .keys()
        .filter(|key| key.starts_with("-#policy_limits_sec_"))
        .collect();
    uncovered.sort();
    for row in &rows {
        let Some(key) = row.entry else { continue };
        assert!(en.contains_key(key), "locale entry {key} is missing");
        assert!(zh.contains_key(key), "locale entry {key} has no zh-TW");
        uncovered.retain(|candidate| *candidate != key);
    }
    assert!(
        uncovered.is_empty(),
        "translations without a refusal: {uncovered:?}"
    );
    for dead in [
        "block_on_exhausted#must_be_a_boolean",
        "copy_max_bytes#must_be_a_positive_safe",
        "display_zone#must_be_a_list_of",
        "max_bases#must_be_a_whole_number",
        "repeat_hours#must_be_a_list_containing",
        "repeat_hours#must_be_null_or_a",
        "reserve_percent_by_runtime#is_not_a_known_setting",
        "start_retry_s#must_be_a_whole_number",
        "update_policy#must_be_an_object",
    ] {
        assert!(!en.contains_key(dead), "dead translation {dead} is back");
        assert!(!zh.contains_key(dead), "dead translation {dead} is back");
    }
}

#[test]
fn review_unknown_key_is_preserved_in_translation() {
    use wefton_cli::cli_output::Language;
    use wefton_cli::text_table::localize_lang;
    let message = "policy.limits.review.invalid options is not a known setting";
    let actual = localize_lang(Language::ZhTw, "review_limits_invalid", message);
    assert_eq!(
        actual,
        "policy.limits.review.invalid options 不是已知的設定"
    );
}

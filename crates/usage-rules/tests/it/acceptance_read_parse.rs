use std::collections::BTreeMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_contracts::usage_records::{
    MeasurementBasis, ReadingCompleteness, ResetSemantics, UsageBinding,
};
use wefton_usage_rules::read_parse::{
    NormalizedRead, ParseOutcome, ParsedWindow, PercentMeaning, ReadFailureReason, ReadStage,
    SourceFamily, SourceFamilyKind, no_usage_data_reason, normalize_read, parse_reset_credits,
    parse_source_output, reason_code, select_family, source_families,
};
use wefton_usage_rules::source_extension::additional_family_parser;

const FX_RPC_GOOD: &str = r#"{"id":2,"result":{"rateLimits":{"limitName":"codex","primary":{"usedPercent":10,"windowDurationMins":300,"resetsAt":1793000000},"secondary":{"usedPercent":40,"windowDurationMins":10080,"resetsAt":1793500000}}}}"#;
const FX_RPC_PARTIAL: &str = r#"{"id":2,"result":{"rateLimits":{"limitName":"codex","primary":{"usedPercent":10,"windowDurationMins":300,"resetsAt":1793000000}}}}"#;
const FX_PCT_GOOD: &str = r#"{"allowance":{"window":{"usedPercent":12.5,"resetsAtMs":1793000000000},"weekly":{"percent":80,"resetsAt":"2026-10-31T00:00:00Z"}}}"#;
const FX_PCT_PARTIAL: &str =
    r#"{"allowance":{"window":{"usedPercent":12.5,"resetsAtMs":1793000000000}}}"#;
const CODEX_STREAM: &str = concat!(
    r#"{"id":1,"result":{"userAgent":"x","codexHome":"/h"}}"#,
    "\n",
    r#"{"method":"remoteControl/status/changed","params":{"installationId":"SECRET-INSTALL"}}"#,
    "\n",
    r#"{"id":2,"result":{"ordinaryUsageAllowed":true,"rateLimits":{"limitId":"codex","limitName":null,"primary":{"usedPercent":30,"windowDurationMins":10080,"resetsAt":1793430541},"secondary":null,"planType":"prolite"},"rateLimitsByLimitId":{"codex":{"limitId":"codex","limitName":null,"primary":{"usedPercent":30,"windowDurationMins":10080,"resetsAt":1793430541},"secondary":null}},"accountId":"SECRET-ACCOUNT"}}"#,
);
const SECONDARY: &str = "Sample Models\tWeekly Limit Remaining\t91%\t2026-10-27T06:52:40Z
Sample Models\tFive Hour Limit Remaining\t95%\t2026-10-24T17:11:58Z
Alternate and MODEL models\tWeekly Limit Remaining\t100%\t2026-10-31T13:09:10Z
Alternate and MODEL models\tFive Hour Limit Remaining\t100%\t2026-10-24T18:09:10Z
Sample 4 Reasoning\tSample 4 Reasoning Weekly Limit\t82%\t2026-10-24T14:39:24Z
";
const CREDITS_ANSWER: &str = concat!(
    r#"{"jsonrpc":"2.0","id":1,"result":{}}"#,
    "\n",
    r#"{"jsonrpc":"2.0","id":2,"result":{"rateLimits":{"limitName":null,"primary":{"usedPercent":25,"windowDurationMins":300,"resetsAt":1893456000}},"rateLimitResetCredits":{"availableCount":2,"credits":[{"id":"RateLimitResetCredit_AAA","resetType":"codexRateLimits","status":"available","grantedAt":1890864000,"expiresAt":1896048000,"title":"Full reset (Weekly + 5 hr)","description":"Thanks"},{"id":"RateLimitResetCredit_BBB","resetType":"codexRateLimits","status":"available","grantedAt":1891728000,"expiresAt":1896912000,"title":"Full reset (Weekly + 5 hr)","description":"Thanks"}]}}}"#,
    "\n",
);
const CODEX_W: [&str; 2] = ["five_hour", "weekly"];
const MUSE_W: [&str; 2] = ["short", "weekly"];

fn at(seconds: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(seconds)
}

fn family(runtime: &str, kind: SourceFamilyKind) -> SourceFamily {
    SourceFamily {
        runtime: runtime.to_string(),
        kind,
        label: runtime.to_string(),
        agent: "usage-agent".to_string(),
        command: "cli".to_string(),
        args: Vec::new(),
        stdin: Vec::new(),
        until: None,
        percent_meaning: None,
        field_path: Vec::new(),
        used_percent_field: None,
        reset_field: None,
        reason_field: None,
        windows: BTreeMap::new(),
        pool: None,
        field: None,
        experimental: false,
        version: None,
        evidence: Vec::new(),
    }
}

fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect()
}

fn codex() -> SourceFamily {
    let mut codex = family("openai.codex", SourceFamilyKind::RpcJson);
    codex.percent_meaning = Some(PercentMeaning::Used);
    codex
}

fn muse() -> SourceFamily {
    let mut muse = family("meta.muse", SourceFamilyKind::JsonPercentWindows);
    muse.field_path = vec!["allowance".to_string()];
    muse.used_percent_field = Some("usedPercent".to_string());
    muse.reset_field = Some("resetsAtMs".to_string());
    muse.reason_field = Some("reason".to_string());
    muse.windows = map(&[("window", "short"), ("weekly", "weekly")]);
    muse.pool = Some("default".to_string());
    muse
}

fn text(meaning: Option<PercentMeaning>) -> SourceFamily {
    let mut text = family("example.secondary", SourceFamilyKind::Text);
    text.percent_meaning = meaning;
    text
}

fn binding(id: &str, runtime: &str) -> UsageBinding {
    UsageBinding {
        project_id: "proj-s16a-fixture".to_string(),
        runtime_or_route_id: runtime.to_string(),
        opaque_source_binding: id.to_string(),
        pool_model_associations: Vec::new(),
        selected_at: at(1_792_998_000),
        assigned_at: None,
        statuses: BTreeMap::new(),
        agent_id: None,
        current_turn: None,
        latest_admitted_turn_start: None,
        configured: true,
    }
}

fn list(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| item.to_string()).collect()
}

fn read(id: &str, applicable: &[&str], outcome: &ParseOutcome) -> NormalizedRead {
    let runtime = if id.contains("codex") {
        "openai.codex"
    } else {
        "meta.muse"
    };
    normalize_read(&binding(id, runtime), &list(applicable), outcome)
}

fn rows(outcome: &ParseOutcome) -> &[ParsedWindow] {
    match outcome {
        ParseOutcome::Windows(rows) => rows,
        _ => &[],
    }
}

fn one<'a>(outcome: &'a ParseOutcome, window: &str) -> &'a ParsedWindow {
    let found: Vec<&ParsedWindow> = rows(outcome)
        .iter()
        .filter(|row| row.window == window)
        .collect();
    assert_eq!(found.len(), 1, "exactly one {window} row");
    found[0]
}

fn check(row: &ParsedWindow, pool: &str, used: f64, reset: SystemTime) {
    assert_eq!(row.pool, pool);
    assert_eq!(
        (row.used_percent, row.remaining_percent),
        (used, 100.0 - used)
    );
    assert_eq!(row.resets_at, reset);
}

fn stage(read: &NormalizedRead) -> &str {
    match read.stage {
        Some(ReadStage::Launch) => "launch",
        Some(ReadStage::Query) => "query",
        Some(ReadStage::Parse) => "parse",
        None => "none",
    }
}

fn failed(read: &NormalizedRead, code: &str, stage_name: &str) {
    assert!(read.windows.is_empty());
    let reason = read.reason.as_ref().map(|reason| reason_code(copy(reason)));
    assert_eq!(reason.as_deref(), Some(code));
    assert_eq!(stage(read), stage_name);
}

fn copy(reason: &ReadFailureReason) -> ReadFailureReason {
    match reason {
        ReadFailureReason::ReadFailure => ReadFailureReason::ReadFailure,
        ReadFailureReason::ParseFailure => ReadFailureReason::ParseFailure,
        ReadFailureReason::Timeout => ReadFailureReason::Timeout,
        ReadFailureReason::CredentialAccess => ReadFailureReason::CredentialAccess,
        ReadFailureReason::Unsupported => ReadFailureReason::Unsupported,
        ReadFailureReason::Unverified => ReadFailureReason::Unverified,
        ReadFailureReason::NoData => ReadFailureReason::NoData,
    }
}

fn quota(read: &NormalizedRead, id: &str, pool: &str, window: &str) -> (f64, f64, SystemTime) {
    let found: Vec<_> = read
        .windows
        .iter()
        .filter(|row| row.quota.window == window)
        .collect();
    assert_eq!(found.len(), 1);
    let (row, q) = (found[0], &found[0].quota);
    let runtime = if id.contains("codex") {
        "openai.codex"
    } else {
        "meta.muse"
    };
    assert_eq!(q.project_id, "proj-s16a-fixture");
    assert_eq!(
        (q.runtime_or_route_id.as_str(), q.opaque_source_id.as_str()),
        (runtime, id)
    );
    assert_eq!((q.pool.as_str(), q.model_scope.as_deref()), (pool, None));
    let semantics = if runtime == "openai.codex" {
        ResetSemantics::FixedReset
    } else {
        ResetSemantics::Unknown
    };
    assert_eq!(row.reset_semantics, semantics);
    assert!(matches!(row.basis, MeasurementBasis::Measured));
    let used = (
        row.used_percent.unwrap_or(-1.0),
        row.remaining_percent.unwrap_or(-1.0),
    );
    (used.0, used.1, row.reset_at_utc.unwrap_or(UNIX_EPOCH))
}

#[test]
fn fx_rpc_good_read_parse() {
    let outcome = parse_source_output(&codex(), FX_RPC_GOOD);
    assert_eq!(rows(&outcome).len(), 2);
    assert!(
        rows(&outcome)
            .iter()
            .all(|row| row.runtime == "openai.codex")
    );
    check(one(&outcome, "five_hour"), "codex", 10.0, at(1_793_000_000));
    check(one(&outcome, "weekly"), "codex", 40.0, at(1_793_500_000));
}

#[test]
fn fx_rpc_good_normalize_read_read_parse() {
    let outcome = parse_source_output(&codex(), FX_RPC_GOOD);
    let read = read("bind-codex-a", &CODEX_W, &outcome);
    assert_eq!(read.windows.len(), 2);
    let five = quota(&read, "bind-codex-a", "codex", "five_hour");
    assert_eq!(five, (10.0, 90.0, at(1_793_000_000)));
    let weekly = quota(&read, "bind-codex-a", "codex", "weekly");
    assert_eq!(weekly, (40.0, 60.0, at(1_793_500_000)));
    assert!(matches!(read.completeness, ReadingCompleteness::Complete));
    assert!(read.missing.is_empty() && read.reason.is_none() && read.stage.is_none());
}

#[test]
fn fx_rpc_partial_normalize_read_parse() {
    let read = read(
        "bind-codex-a",
        &CODEX_W,
        &parse_source_output(&codex(), FX_RPC_PARTIAL),
    );
    assert_eq!(read.windows.len(), 1);
    quota(&read, "bind-codex-a", "codex", "five_hour");
    assert!(matches!(read.completeness, ReadingCompleteness::Partial));
    assert_eq!(read.missing, ["weekly"]);
}

#[test]
fn fx_rpc_empty_no_data_read_parse() {
    let outcome = parse_source_output(&codex(), r#"{"id":2,"result":{}}"#);
    assert!(matches!(outcome, ParseOutcome::NoData));
    failed(
        &read("bind-codex-a", &CODEX_W, &outcome),
        "no_data",
        "parse",
    );
}

#[test]
fn fx_rpc_unparsable_parse_failure_read_parse() {
    for text in ["not-json{{{", "garbage"] {
        let outcome = parse_source_output(&codex(), text);
        assert!(matches!(outcome, ParseOutcome::ParseFailure));
        failed(
            &read("bind-codex-a", &CODEX_W, &outcome),
            "parse_failure",
            "parse",
        );
    }
}

#[test]
fn fx_pct_good_parse_read_parse() {
    let outcome = parse_source_output(&muse(), FX_PCT_GOOD);
    assert_eq!(rows(&outcome).len(), 2);
    assert!(rows(&outcome).iter().all(|row| row.runtime == "meta.muse"));
    check(one(&outcome, "short"), "default", 12.5, at(1_793_000_000));
    check(one(&outcome, "weekly"), "default", 80.0, at(1_793_404_800));
}

#[test]
fn fx_pct_good_normalize_read_parse() {
    let read = read(
        "bind-muse-a",
        &MUSE_W,
        &parse_source_output(&muse(), FX_PCT_GOOD),
    );
    assert_eq!(read.windows.len(), 2);
    assert_eq!(quota(&read, "bind-muse-a", "default", "short").0, 12.5);
    assert_eq!(quota(&read, "bind-muse-a", "default", "weekly").0, 80.0);
    assert!(matches!(read.completeness, ReadingCompleteness::Complete));
    assert!(read.missing.is_empty());
}

#[test]
fn fx_pct_partial_normalize_read_parse() {
    let read = read(
        "bind-muse-a",
        &MUSE_W,
        &parse_source_output(&muse(), FX_PCT_PARTIAL),
    );
    assert_eq!(read.windows.len(), 1);
    quota(&read, "bind-muse-a", "default", "short");
    assert!(matches!(read.completeness, ReadingCompleteness::Partial));
    assert_eq!(read.missing, ["weekly"]);
}

#[test]
fn fx_pct_empty_stdout_no_data_read_parse() {
    let outcome = parse_source_output(&muse(), "");
    assert!(matches!(outcome, ParseOutcome::NoData));
    failed(&read("bind-muse-a", &MUSE_W, &outcome), "no_data", "parse");
}

#[test]
fn fx_pct_reason_field_no_data_read_parse() {
    let window = r#""window":{"usedPercent":10,"resetsAtMs":1793000000000}"#;
    let reason = format!(r#"{{"allowance":{{"reason":"SYNTHETIC_PRIVATE",{window}}}}}"#);
    for text in [reason.as_str(), r#"{"allowance":{}}"#] {
        let outcome = parse_source_output(&muse(), text);
        assert!(matches!(outcome, ParseOutcome::NoData));
        let read = read("bind-muse-a", &MUSE_W, &outcome);
        failed(&read, "no_data", "parse");
        assert!(
            read.missing
                .iter()
                .all(|text| !text.contains("SYNTHETIC_PRIVATE"))
        );
    }
}

#[test]
fn fx_pct_invalid_meter_no_data_read_parse() {
    let text = r#"{"allowance":{"window":{"usedPercent":"bad","resetsAtMs":1793000000000}}}"#;
    let outcome = parse_source_output(&muse(), text);
    assert!(matches!(outcome, ParseOutcome::NoData));
    failed(&read("bind-muse-a", &MUSE_W, &outcome), "no_data", "parse");
}

#[test]
fn fx_pct_unparsable_parse_failure_read_parse() {
    let outcome = parse_source_output(&muse(), "not-json{{{");
    assert!(matches!(outcome, ParseOutcome::ParseFailure));
    failed(
        &read("bind-muse-a", &MUSE_W, &outcome),
        "parse_failure",
        "parse",
    );
}

#[test]
fn b2_numeric_and_string_forms_read_parse() {
    let numeric = r#"{"allowance":{"window":{"usedPercent":62,"resetsAtMs":1893456000000}}}"#;
    let legacy = r#"{"allowance":{"window":{"percent":62,"resetsAt":"2030-01-01T00:00:00Z"}}}"#;
    for text in [numeric, legacy] {
        let outcome = parse_source_output(&muse(), text);
        assert_eq!(rows(&outcome).len(), 1);
        check(one(&outcome, "short"), "default", 62.0, at(1_893_456_000));
    }
}

fn pct_meter(meter: &str) -> ParseOutcome {
    parse_source_output(&muse(), &format!(r#"{{"allowance":{{"window":{meter}}}}}"#))
}

#[test]
fn u1_invalid_meters_dropped_read_parse() {
    for meter in [
        r#"{"usedPercent":-1,"resetsAtMs":1793000000000}"#,
        r#"{"usedPercent":101,"resetsAtMs":1793000000000}"#,
        r#"{"usedPercent":10,"resetsAtMs":1e100}"#,
        r#"{"usedPercent":null,"resetsAtMs":1793000000000}"#,
    ] {
        assert!(matches!(pct_meter(meter), ParseOutcome::NoData), "{meter}");
    }
}

#[test]
fn u1_rpc_single_weekly_row_read_parse() {
    let outcome = parse_source_output(&codex(), CODEX_STREAM);
    assert_eq!(rows(&outcome).len(), 1);
    let weekly = one(&outcome, "weekly");
    check(weekly, "codex", 30.0, at(1_793_430_541));
    assert_eq!(weekly.runtime, "openai.codex");
    let texts = [&weekly.runtime, &weekly.pool, &weekly.window];
    assert!(texts.iter().all(|text| !text.contains("SECRET")));
}

#[test]
fn u1_rpc_no_answer_line_read_parse() {
    let outcome = parse_source_output(&codex(), r#"{"id":1,"result":{}}"#);
    assert!(matches!(outcome, ParseOutcome::ParseFailure));
}

fn failed_code(outcome: &ParseOutcome) -> Option<&str> {
    match outcome {
        ParseOutcome::QueryFailed(code) => Some(code),
        _ => None,
    }
}

#[test]
fn u1_rpc_error_short_code_read_parse() {
    let text = r#"{"id":2,"error":{"code":-32600,"message":"token expired for SECRET-ACCOUNT"}}"#;
    let outcome = parse_source_output(&codex(), text);
    assert_eq!(failed_code(&outcome), Some("query_failed_32600"));
    assert!(!failed_code(&outcome).unwrap_or_default().contains("SECRET"));
}

#[test]
fn rpc_error_code_secret_is_dropped() {
    let text = r#"{"id":2,"error":{"code":"syntheticprivate","message":"token expired"}}"#;
    let outcome = parse_source_output(&codex(), text);
    assert_eq!(failed_code(&outcome), Some("query_failed"));
    assert!(!failed_code(&outcome).unwrap().contains("syntheticprivate"));
}

#[test]
fn u1_rpc_error_without_code_read_parse() {
    let outcome = parse_source_output(&codex(), r#"{"id":2,"error":"x"}"#);
    assert_eq!(failed_code(&outcome), Some("query_failed"));
}

#[test]
fn u1_rpc_error_stage_query_read_parse() {
    let outcome = ParseOutcome::QueryFailed("query_failed_32600".to_string());
    let result = read("bind-codex-a", &CODEX_W, &outcome);
    assert!(result.windows.is_empty());
    assert!(matches!(
        result.reason,
        Some(ReadFailureReason::ReadFailure)
    ));
    assert!(matches!(result.stage, Some(ReadStage::Query)));
}

#[test]
fn u1_rpc_retry_error_and_malformed_read_parse() {
    let text = r#"{"id":2,"error":{"code":-32603,"message":"boom"}}"#;
    let error = parse_source_output(&codex(), text);
    assert_eq!(failed_code(&error), Some("query_failed_32603"));
    let malformed = parse_source_output(&codex(), "nonsense");
    assert!(matches!(malformed, ParseOutcome::ParseFailure));
}

#[test]
fn u1_rpc_two_windows_by_duration_read_parse() {
    let limits = r#"{"limitId":"codex","limitName":null,"primary":{"usedPercent":25,"windowDurationMins":300,"resetsAt":1893456000},"secondary":{"usedPercent":60,"windowDurationMins":10080,"resetsAt":1894060800}}"#;
    let by_id = format!(r#""rateLimitsByLimitId":{{"codex":{limits}}}"#);
    let text = format!(r#"{{"id":2,"result":{{"rateLimits":{limits},{by_id}}}}}"#);
    let outcome = parse_source_output(&codex(), &text);
    assert_eq!(rows(&outcome).len(), 2);
    check(one(&outcome, "five_hour"), "codex", 25.0, at(1_893_456_000));
    check(one(&outcome, "weekly"), "codex", 60.0, at(1_894_060_800));
}

#[test]
fn u1_text_secondary_rows_read_parse() {
    let outcome = parse_source_output(&text(Some(PercentMeaning::Remaining)), SECONDARY);
    let got: Vec<(&str, &str, f64, f64)> = rows(&outcome)
        .iter()
        .map(|row| {
            (
                row.pool.as_str(),
                row.window.as_str(),
                row.used_percent,
                row.remaining_percent,
            )
        })
        .collect();
    let expected = [
        ("Sample Models", "weekly", 9.0, 91.0),
        ("Sample Models", "five_hour", 5.0, 95.0),
        ("Alternate and MODEL models", "weekly", 0.0, 100.0),
        ("Alternate and MODEL models", "five_hour", 0.0, 100.0),
        ("Sample 4 Reasoning", "model_weekly", 18.0, 82.0),
    ];
    assert_eq!(got, expected);
    assert_eq!(rows(&outcome)[0].resets_at, at(1_793_083_960));
}

#[test]
fn u1_text_no_usable_line_read_parse() {
    let outcome = parse_source_output(&text(None), "Authentication required");
    assert!(matches!(outcome, ParseOutcome::ParseFailure));
}

#[test]
fn u1_text_space_separated_read_parse() {
    let line = "Sample Models  Weekly Limit Remaining 91% 2026-10-27T06:52:40Z";
    let outcome = parse_source_output(&text(Some(PercentMeaning::Remaining)), line);
    assert_eq!(rows(&outcome).len(), 1);
    assert_eq!(one(&outcome, "weekly").used_percent, 9.0);
}

#[test]
fn u1_reset_credits_two_available_read_parse() {
    let credits = parse_reset_credits(CREDITS_ANSWER).expect("credits");
    assert_eq!(credits.available, 2);
    assert_eq!(credits.earliest_expires_at, Some(at(1_896_048_000)));
    let title = credits.title.unwrap_or_default();
    assert_eq!(title, "Full reset (Weekly + 5 hr)");
    assert!(!title.contains("RateLimitResetCredit"));
}

fn credits_answer(credits: &str) -> String {
    format!("{{\"id\":2,\"result\":{{\"rateLimits\":{{}}{credits}}}}}\n")
}

fn credits(list: &str) -> String {
    credits_answer(&format!(
        r#","rateLimitResetCredits":{{"credits":[{list}]}}"#
    ))
}

#[test]
fn u1_reset_credits_zero_count_read_parse() {
    let none = r#","rateLimitResetCredits":{"availableCount":0,"credits":[]}"#;
    assert!(parse_reset_credits(&credits_answer(none)).is_none());
}

#[test]
fn u1_reset_credits_used_only_read_parse() {
    let used = credits(r#"{"status":"used","expiresAt":1}"#);
    assert!(parse_reset_credits(&used).is_none());
}

#[test]
fn u1_reset_credits_field_absent_read_parse() {
    assert!(parse_reset_credits(&credits_answer("")).is_none());
}

#[test]
fn u1_reset_credits_not_json_read_parse() {
    assert!(parse_reset_credits("not json").is_none());
}

#[test]
fn s16_1_reason_codes_read_parse() {
    let reasons = [
        ReadFailureReason::ReadFailure,
        ReadFailureReason::ParseFailure,
        ReadFailureReason::Timeout,
        ReadFailureReason::CredentialAccess,
        ReadFailureReason::Unsupported,
        ReadFailureReason::Unverified,
        ReadFailureReason::NoData,
    ];
    let codes: Vec<String> = reasons.into_iter().map(reason_code).collect();
    let expected = [
        "read_failure",
        "parse_failure",
        "timeout",
        "credential_access",
        "unsupported",
        "unverified",
        "no_data",
    ];
    assert_eq!(codes, expected);
}

#[test]
fn s16_1_no_usage_data_public_code_read_parse() {
    assert_eq!(no_usage_data_reason(), "no_usage_data_in_the_reply");
    assert_eq!(reason_code(ReadFailureReason::NoData), "no_data");
    assert_ne!(
        no_usage_data_reason(),
        reason_code(ReadFailureReason::NoData)
    );
}

#[test]
fn s16_1_select_family_by_runtime_id_read_parse() {
    let families = [codex(), muse()];
    let selected = select_family(&families, "meta.muse").expect("muse row");
    assert_eq!(selected.runtime, "meta.muse");
    assert!(matches!(
        selected.kind,
        SourceFamilyKind::JsonPercentWindows
    ));
    assert!(select_family(&families, "pi.pi").is_none());
    assert!(select_family(&families, "muse").is_none());
}

#[test]
fn s16_1_registry_three_rows_read_parse() {
    let families = source_families().expect("registry loads");
    let runtimes: Vec<&str> = families
        .iter()
        .map(|family| family.runtime.as_str())
        .collect();
    assert_eq!(
        runtimes,
        [
            "openai.codex",
            "meta.muse",
            "xai.grok",
            "google.agy",
            "github.copilot"
        ]
    );
    let (codex, muse) = (&families[0], &families[1]);
    assert!(matches!(codex.kind, SourceFamilyKind::RpcJson));
    assert_eq!(
        (codex.label.as_str(), codex.command.as_str()),
        ("codex", "codex")
    );
    assert!(matches!(codex.percent_meaning, Some(PercentMeaning::Used)));
    assert!(matches!(muse.kind, SourceFamilyKind::JsonPercentWindows));
    assert_eq!(muse.field_path, ["allowance"]);
    assert_eq!(
        muse.windows,
        map(&[("window", "short"), ("weekly", "weekly")])
    );
    assert_eq!(muse.pool.as_deref(), Some("default"));
}

#[test]
fn s16_1_source_extension_none_source_extension() {
    for family in [codex(), muse(), text(None)] {
        assert!(additional_family_parser(&family).is_none());
    }
}

#[test]
fn muse_schema_v1_top_level_windows() {
    let family = select_family(&source_families().unwrap(), "meta.muse").unwrap();
    let output = r#"{"schemaVersion":1,"window":{"usedPercent":0,"resetsAtMs":1796381270000},"weekly":{"usedPercent":0,"resetsAtMs":1796381270000}}"#;
    let ParseOutcome::Windows(rows) = parse_source_output(&family, output) else {
        panic!("expected windows")
    };
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|row| row.used_percent == 0.0));
}

mod rt12a_codex {
    use std::io::{BufRead, BufReader, Write};
    use std::process::{Command, Stdio};
    use wefton_usage_rules::read_parse::{ParseOutcome, select_family, source_families};
    use wefton_usage_rules::source_extension::codex_usage_exchange;

    const FAKE_ENV: &str = "WEFTON_RT12A_FAKE_CODEX_SERVER";

    fn fake_server() {
        let stdin = std::io::stdin();
        let mut lines = stdin.lock().lines();
        let init = lines.next().expect("fake reads init").expect("init line");
        assert_eq!(
            init,
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"clientInfo\":{\"name\":\"wefton-usage\",\"version\":\"1\"}}}"
        );
        let mut stdout = std::io::stdout().lock();
        writeln!(stdout, "{{\"id\":1,\"result\":{{}}}}").expect("fake writes init result");
        stdout.flush().expect("fake flushes init result");
        let ready = lines.next().expect("fake reads ready").expect("ready line");
        let query = lines.next().expect("fake reads query").expect("query line");
        assert_eq!(ready, "{\"jsonrpc\":\"2.0\",\"method\":\"initialized\"}");
        assert_eq!(
            query,
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"account/rateLimits/read\"}"
        );
        writeln!(stdout, "{{\"id\":2,\"result\":{{\"rateLimits\":{{\"primary\":{{\"usedPercent\":51,\"windowDurationMins\":10080,\"resetsAt\":1796381270}},\"secondary\":null,\"credits\":{{\"hasCredits\":true,\"balance\":\"12.50\"}},\"spendControlReached\":false,\"rateLimitReachedType\":null,\"planType\":\"pro\"}}}}}}").expect("fake writes limits");
        stdout.flush().expect("fake flushes limits");
    }

    struct SkipHarness<R> {
        inner: R,
        pending: Vec<u8>,
        primed: bool,
    }

    impl<R: std::io::BufRead> SkipHarness<R> {
        fn new(inner: R) -> Self {
            Self {
                inner,
                pending: Vec::new(),
                primed: false,
            }
        }
        fn prime(&mut self) -> std::io::Result<()> {
            if self.primed {
                return Ok(());
            }
            self.primed = true;
            let mut line = String::new();
            loop {
                line.clear();
                if self.inner.read_line(&mut line)? == 0 {
                    break;
                }
                if line.trim_start().starts_with('{') {
                    self.pending.extend_from_slice(line.as_bytes());
                    break;
                }
            }
            Ok(())
        }
    }

    impl<R: std::io::BufRead> std::io::Read for SkipHarness<R> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.prime()?;
            if self.pending.is_empty() {
                return self.inner.read(buf);
            }
            let n = self.pending.len().min(buf.len());
            buf[..n].copy_from_slice(&self.pending[..n]);
            self.pending.drain(..n);
            Ok(n)
        }
    }

    impl<R: std::io::BufRead> std::io::BufRead for SkipHarness<R> {
        fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
            self.prime()?;
            if self.pending.is_empty() {
                return self.inner.fill_buf();
            }
            Ok(self.pending.as_slice())
        }
        fn consume(&mut self, amt: usize) {
            if self.pending.is_empty() {
                self.inner.consume(amt);
                return;
            }
            self.pending.drain(..amt.min(self.pending.len()));
        }
    }

    #[test]
    fn skip_harness_replays_first_protocol_line() {
        let input = b"running 1 test\n{\"id\":1,\"result\":{}}\n{\"id\":2,\"result\":{}}\n";
        let mut harness = SkipHarness::new(&input[..]);
        let mut line = String::new();
        harness.read_line(&mut line).unwrap();
        assert_eq!(line, "{\"id\":1,\"result\":{}}\n");
        line.clear();
        harness.read_line(&mut line).unwrap();
        assert_eq!(line, "{\"id\":2,\"result\":{}}\n");
    }

    #[test]
    fn skip_harness_passes_clean_streams_through() {
        let input = b"{\"id\":1,\"result\":{}}\n";
        let mut harness = SkipHarness::new(&input[..]);
        let mut line = String::new();
        harness.read_line(&mut line).unwrap();
        assert_eq!(line, "{\"id\":1,\"result\":{}}\n");
    }

    #[test]
    fn skip_harness_stops_at_eof_without_protocol() {
        let input = b"running 1 test\n";
        let mut harness = SkipHarness::new(&input[..]);
        let mut line = String::new();
        assert_eq!(harness.read_line(&mut line).unwrap(), 0);
    }

    struct CountReads {
        inner: std::io::Cursor<Vec<u8>>,
        calls: usize,
    }

    impl std::io::Read for CountReads {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.calls += 1;
            <std::io::Cursor<Vec<u8>> as std::io::Read>::read(&mut self.inner, buf)
        }
    }

    impl std::io::BufRead for CountReads {
        fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
            self.calls += 1;
            self.inner.fill_buf()
        }
        fn consume(&mut self, amt: usize) {
            self.inner.consume(amt)
        }
    }

    #[test]
    fn skip_harness_defers_io_until_first_read() {
        let inner = CountReads {
            inner: std::io::Cursor::new(b"running 1 test\n{\"id\":1,\"result\":{}}\n".to_vec()),
            calls: 0,
        };
        let mut harness = SkipHarness::new(inner);
        assert_eq!(harness.inner.calls, 0);
        let mut line = String::new();
        harness.read_line(&mut line).unwrap();
        assert_eq!(line, "{\"id\":1,\"result\":{}}\n");
        assert!(harness.inner.calls > 0);
    }

    #[test]
    fn stdio_handshake_and_weekly_window() {
        if std::env::var_os(FAKE_ENV).is_some() {
            fake_server();
            return;
        }
        let exe = std::env::current_exe().expect("test binary path");
        let mut child = Command::new(exe)
            .args([
                "--nocapture",
                "--exact",
                "acceptance_read_parse::rt12a_codex::stdio_handshake_and_weekly_window",
            ])
            .env(FAKE_ENV, "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("fake server spawns");
        let mut stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let mut stderr = child.stderr.take().unwrap();
        let mut harness = SkipHarness::new(stdout);
        let family = select_family(&source_families().unwrap(), "openai.codex").unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let outcome = std::thread::scope(|s| {
            s.spawn(|| {
                let result = codex_usage_exchange(&family, &mut harness, &mut stdin);
                drop(stdin);
                let mut err_text = String::new();
                let mut out_text = String::new();
                use std::io::Read as _;
                let _ = stderr.read_to_string(&mut err_text);
                let _ = harness.read_to_string(&mut out_text);
                let _ = tx.send((result, err_text, out_text));
            });
            rx.recv_timeout(std::time::Duration::from_secs(60))
                .map_err(|_| {
                    let _ = child.kill();
                    let _ = child.wait();
                })
        });
        let (result, err_text, out_text) =
            outcome.unwrap_or_else(|_| panic!("codex handshake timed out after 20s"));
        let status = child.wait().expect("reap fake server");
        assert!(
            status.success(),
            "fake server failed stdout={out_text} stderr={err_text}"
        );
        let result = result.unwrap();
        let ParseOutcome::Windows(rows) = result else {
            panic!("expected window")
        };
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].window, "weekly");
        assert_eq!(rows[0].used_percent, 51.0);
    }
}

mod rt12a_grok {
    use std::time::{Duration, UNIX_EPOCH};
    use wefton_usage_rules::source_extension::{
        GROK_HOLD_THRESHOLD, grok_billing_notice_key, grok_hold, parse_grok_usage,
    };

    #[test]
    fn grok_subscription_and_hold() {
        let fixture = r#"{"status":"active","plan":"pro","period":"monthly","usedPercent":2.4038,"resetsAt":"2026-12-02T19:11:32Z","payAsYouGo":{"mode":"unlimited","usedCents":0}}"#;
        let family = wefton_usage_rules::read_parse::select_family(
            &wefton_usage_rules::read_parse::source_families().unwrap(),
            "xai.grok",
        )
        .unwrap();
        assert_eq!(family.args, ["usage", "--json"]);
        assert!(
            matches!(wefton_usage_rules::read_parse::parse_source_output(&family, fixture),
        wefton_usage_rules::read_parse::ParseOutcome::Windows(rows) if rows.len() == 1)
        );
        let mut usage = parse_grok_usage(fixture).unwrap();
        assert_eq!(usage.used_percent, 2.4038);
        assert_eq!(usage.used_cents, 0);
        let now = UNIX_EPOCH + Duration::from_secs(10000);
        assert!(!grok_hold(Some(&usage), now, now, GROK_HOLD_THRESHOLD));
        usage.used_percent = 95.0;
        assert!(grok_hold(Some(&usage), now, now, GROK_HOLD_THRESHOLD));
        let billed = r#"{"status":"active","plan":"pro","period":"monthly","usedPercent":2.4038,"resetsAt":"2026-12-02T19:11:32Z","payAsYouGo":{"mode":"unlimited","usedCents":125}}"#;
        usage = parse_grok_usage(billed).unwrap();
        assert_eq!(usage.used_percent, 2.4038);
        assert_eq!(usage.used_cents, 125);
        assert!(grok_hold(Some(&usage), now, now, GROK_HOLD_THRESHOLD));
        assert_eq!(
            grok_billing_notice_key(&usage, "default"),
            grok_billing_notice_key(&usage, "default")
        );
        usage.used_cents = 0;
        assert!(grok_hold(
            Some(&usage),
            now - Duration::from_secs(7200),
            now,
            GROK_HOLD_THRESHOLD
        ));
        assert!(grok_hold(None, now, now, GROK_HOLD_THRESHOLD));
        assert!(parse_grok_usage("{").is_none());
    }
}

#[test]
fn rt12a_codex_metadata() {
    let data = r#"{"id":2,"result":{"rateLimits":{"planType":"pro","spendControlReached":false,"rateLimitReachedType":"weekly","credits":{"hasCredits":true,"unlimited":false,"balance":"12.50"}}}}"#;
    let meta = wefton_usage_rules::source_extension::parse_codex_metadata(data).unwrap();
    assert_eq!(meta.plan_type.as_deref(), Some("pro"));
    assert_eq!(meta.rate_limit_reached_type.as_deref(), Some("weekly"));
    assert_eq!(meta.spend_control_reached, Some(false));
    assert_eq!(meta.has_credits, Some(true));
    assert_eq!(meta.unlimited_credits, Some(false));
    assert_eq!(meta.credit_balance.as_deref(), Some("12.50"));
}

#[test]
fn quotaread_rpc_preserves_vendor_durations() {
    let text = r#"{"id":2,"result":{"rateLimits":{"limitId":"codex","primary":{"usedPercent":20,"windowDurationMins":60,"resetsAt":1900000000},"secondary":{"usedPercent":30,"windowDurationMins":300,"resetsAt":1900001000}}}}"#;
    let short = parse_source_output(&codex(), text);
    assert_eq!(rows(&short).len(), 2);
    assert_eq!(one(&short, "60m").used_percent, 20.0);
    assert_eq!(one(&short, "five_hour").used_percent, 30.0);
    let text = r#"{"id":2,"result":{"rateLimits":{"limitId":"codex","primary":{"usedPercent":30,"windowDurationMins":43200,"resetsAt":1900000000},"secondary":{"usedPercent":5,"resetsAt":1900001000}}}}"#;
    let long = parse_source_output(&codex(), text);
    assert_eq!(rows(&long).len(), 2);
    assert_eq!(one(&long, "43200m").used_percent, 30.0);
    use wefton_usage_rules::default_pools::{line, pace_allows_at};
    let reset = one(&long, "43200m").resets_at;
    let now = reset - std::time::Duration::from_secs(25 * 86_400);
    let budget = line("openai.codex", "43200m", Some(reset), now).unwrap();
    assert!((budget - 26.666_666_667).abs() < 0.001, "{budget}");
    assert_eq!(
        pace_allows_at("43200m", 30.0, reset),
        reset - std::time::Duration::from_secs(24 * 86_400)
    );
    assert_eq!(
        line("openai.codex", "secondary_unknown", Some(reset), now),
        None
    );
    assert_eq!(one(&long, "secondary_unknown").used_percent, 5.0);
    assert_eq!(
        one(&parse_source_output(&codex(), CODEX_STREAM), "weekly").used_percent,
        30.0
    );
}

#[test]
fn quotaread_rpc_limit_ids_keep_model_and_account_separate() {
    let text = r#"{"id":2,"result":{"rateLimitsByLimitId":{"codex":{"limitName":"GPT-5.3-Codex-Spark","primary":{"usedPercent":5,"windowDurationMins":300,"resetsAt":1900000000}},"spark":{"limitName":"GPT-5.3-Codex-Spark","primary":{"usedPercent":100,"windowDurationMins":300,"resetsAt":1900000000}},"unmapped":{"limitName":"Another bucket","primary":{"usedPercent":100,"windowDurationMins":300,"resetsAt":1900000000}}}}}"#;
    let parsed = parse_source_output(&codex(), text);
    let read = read("bind-codex-a", &CODEX_W, &parsed);
    assert_eq!(read.windows.len(), 3);
    let group = |pool| {
        read.windows
            .iter()
            .find(|row| row.quota.pool == pool)
            .unwrap()
            .quota
            .group()
    };
    assert!(group("codex").applies_to(Some("gpt-5.4")));
    assert!(!group("spark").applies_to(Some("gpt-5.4")));
    assert!(group("spark").applies_to(Some("gpt-5.3-codex-spark")));
    assert!(!group("unmapped").applies_to(Some("")));
    assert!(!group("unmapped").applies_to(Some("gpt-5.3-codex-spark")));
}

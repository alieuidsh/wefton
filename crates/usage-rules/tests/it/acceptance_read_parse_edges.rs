use std::collections::BTreeMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_contracts::usage_records::{PoolModelAssociation, ReadingCompleteness, UsageBinding};
use wefton_usage_rules::read_parse::{
    NormalizedRead, ParseOutcome, ParsedWindow, PercentMeaning, ReadFailureReason, ReadStage,
    SourceFamily, SourceFamilyKind, normalize_read, parse_reset_credits, parse_source_output,
    reason_code, select_family, source_families,
};
use wefton_usage_rules::source_extension::additional_family_parser;

const FX_RPC_GOOD: &str = r#"{"id":2,"result":{"rateLimits":{"limitName":"codex","primary":{"usedPercent":10,"windowDurationMins":300,"resetsAt":1793000000},"secondary":{"usedPercent":40,"windowDurationMins":10080,"resetsAt":1793500000}}}}"#;
const FX_RPC_PARTIAL: &str = r#"{"id":2,"result":{"rateLimits":{"limitName":"codex","primary":{"usedPercent":10,"windowDurationMins":300,"resetsAt":1793000000}}}}"#;
const FX_PCT_GOOD: &str = r#"{"allowance":{"window":{"usedPercent":12.5,"resetsAtMs":1793000000000},"weekly":{"percent":80,"resetsAt":"2026-10-31T00:00:00Z"}}}"#;
const PCT_ONE: &str = r#"{"allowance":{"window":{"usedPercent":10,"resetsAtMs":1793000000000}}}"#;
const CODEX_W: [&str; 2] = ["five_hour", "weekly"];

fn at(seconds: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(seconds)
}

fn before_epoch(seconds: u64) -> SystemTime {
    UNIX_EPOCH - Duration::from_secs(seconds)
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

fn credits_answer(credits: &str) -> String {
    format!("{{\"id\":2,\"result\":{{\"rateLimits\":{{}}{credits}}}}}\n")
}

fn credits(list: &str) -> String {
    credits_answer(&format!(
        r#","rateLimitResetCredits":{{"credits":[{list}]}}"#
    ))
}

fn pct_meter(meter: &str) -> ParseOutcome {
    parse_source_output(&muse(), &format!(r#"{{"allowance":{{"window":{meter}}}}}"#))
}

fn pct_used(used: f64) -> ParseOutcome {
    pct_meter(&format!(
        r#"{{"usedPercent":{used},"resetsAtMs":1793000000000}}"#
    ))
}

fn scoped(pools: &[(&str, &str)]) -> UsageBinding {
    let mut scoped = binding("bind-codex-a", "openai.codex");
    for (pool, scope) in pools {
        let (pool, model_scope) = (pool.to_string(), Some(scope.to_string()));
        scoped
            .pool_model_associations
            .push(PoolModelAssociation { pool, model_scope });
    }
    scoped
}

fn scopes(read: &NormalizedRead) -> Vec<Option<&str>> {
    read.windows
        .iter()
        .map(|row| row.quota.model_scope.as_deref())
        .collect()
}

#[test]
fn edge_select_family_inputs() {
    let families = [codex(), muse()];
    assert!(select_family(&[], "openai.codex").is_none());
    for runtime in ["", "  ", "méta.muse"] {
        assert!(select_family(&families, runtime).is_none(), "{runtime:?}");
    }
    let picked = select_family(&families, "openai.codex").map(|family| family.runtime);
    assert_eq!(picked.as_deref(), Some("openai.codex"));
    let mut second = codex();
    second.label = "second".to_string();
    let twice = [codex(), second];
    let label = select_family(&twice, "openai.codex").map(|family| family.label);
    assert_eq!(label.as_deref(), Some("openai.codex"));
}

#[test]
fn edge_registry_rows_have_no_additional_parser() {
    for family in source_families().expect("registry") {
        assert!(additional_family_parser(&family).is_none());
    }
}

#[test]
fn edge_rpc_single_part_control() {
    let outcome = parse_source_output(&codex(), FX_RPC_PARTIAL);
    assert_eq!(rows(&outcome).len(), 1);
    check(one(&outcome, "five_hour"), "codex", 10.0, at(1_793_000_000));
}

#[test]
fn edge_pct_single_window_control() {
    let outcome = parse_source_output(&muse(), PCT_ONE);
    assert_eq!(rows(&outcome).len(), 1);
    check(one(&outcome, "short"), "default", 10.0, at(1_793_000_000));
}

#[test]
fn edge_parse_whitespace_only_no_data() {
    for family in [codex(), muse(), text(None)] {
        let outcome = parse_source_output(&family, " \n\t ");
        assert!(matches!(outcome, ParseOutcome::NoData));
    }
}

#[test]
fn edge_pct_used_percent_at_bound() {
    for used in [0.0, 99.0, 100.0] {
        check(
            one(&pct_used(used), "short"),
            "default",
            used,
            at(1_793_000_000),
        );
    }
    assert_eq!(rows(&pct_used(100.0)).len(), 1);
}

#[test]
fn edge_pct_used_percent_above_bound() {
    assert!(matches!(pct_used(101.0), ParseOutcome::NoData));
    assert!(matches!(pct_used(100.5), ParseOutcome::NoData));
}

#[test]
fn edge_parse_unknown_keys_and_shapes() {
    let monthly = r#""monthly":{"usedPercent":5,"resetsAtMs":1}"#;
    let window = r#""window":{"usedPercent":10,"resetsAtMs":1793000000000}"#;
    let extra = format!(r#"{{"account":"PRIVATE","allowance":{{{window},{monthly}}}}}"#);
    let outcome = parse_source_output(&muse(), &extra);
    assert_eq!(rows(&outcome).len(), 1);
    check(one(&outcome, "short"), "default", 10.0, at(1_793_000_000));
    let shapes = [(r#"{"allowance":"x"}"#, true), ("[1]", true), ("{}", false)];
    for (shape, failure) in shapes {
        let outcome = parse_source_output(&muse(), shape);
        assert!(
            matches!(outcome, ParseOutcome::ParseFailure) == failure,
            "{shape}"
        );
        assert!(
            matches!(outcome, ParseOutcome::NoData) != failure,
            "{shape}"
        );
    }
    let array = parse_source_output(&codex(), r#"{"id":2,"result":[]}"#);
    assert!(matches!(array, ParseOutcome::ParseFailure));
}

#[test]
fn edge_parse_non_ascii_and_negative() {
    let line = "Modèles  Weekly Limit Remaining 91% 2026-10-27T06:52:40Z";
    let outcome = parse_source_output(&text(None), line);
    check(one(&outcome, "weekly"), "Modèles", 9.0, at(1_793_083_960));
    let part = r#""primary":{"usedPercent":-5,"windowDurationMins":300,"resetsAt":-1}"#;
    let named = format!(r#"{{"id":2,"result":{{"rateLimits":{{"limitName":"コード",{part}}}}}}}"#);
    let outcome = parse_source_output(&codex(), &named);
    check(one(&outcome, "five_hour"), "codex", 0.0, before_epoch(1));
    assert_eq!(rows(&outcome).len(), 1);
}

#[test]
fn edge_parse_duplicates() {
    let first = r#""primary":{"usedPercent":5,"windowDurationMins":10080,"resetsAt":1793000000}"#;
    let again = r#""secondary":{"usedPercent":9,"windowDurationMins":20000,"resetsAt":1793000000}"#;
    let text_rpc = format!(r#"{{"id":2,"result":{{"rateLimits":{{{first},{again}}}}}}}"#);
    let outcome = parse_source_output(&codex(), &text_rpc);
    assert_eq!(rows(&outcome).len(), 2);
    assert_eq!(one(&outcome, "weekly").used_percent, 5.0);
    assert_eq!(one(&outcome, "20000m").used_percent, 9.0);
    let line = "Sample Models\tWeekly Limit Remaining\t91%\t2026-10-27T06:52:40Z";
    let twice = parse_source_output(&text(None), &format!("{line}\n{line}"));
    assert_eq!(rows(&twice).len(), 2);
}

#[test]
fn edge_family_variants() {
    let mut empty = muse();
    empty.windows = BTreeMap::new();
    assert!(matches!(
        parse_source_output(&empty, FX_PCT_GOOD),
        ParseOutcome::NoData
    ));
    let mut root = muse();
    root.field_path = Vec::new();
    let flat = r#"{"window":{"usedPercent":10,"resetsAtMs":1793000000000}}"#;
    check(
        one(&parse_source_output(&root, flat), "short"),
        "default",
        10.0,
        at(1_793_000_000),
    );
    let line = "Pool  Weekly 70% 2026-10-27T06:52:40Z";
    let remaining = parse_source_output(&text(None), line);
    assert_eq!(one(&remaining, "weekly").used_percent, 30.0);
    let used = parse_source_output(&text(Some(PercentMeaning::Used)), line);
    assert_eq!(one(&used, "weekly").used_percent, 70.0);
    let mut monthly = muse();
    monthly.windows = map(&[("monthly", "monthly")]);
    assert!(matches!(
        parse_source_output(&monthly, FX_PCT_GOOD),
        ParseOutcome::NoData
    ));
    let mut limited = family("example.limited", SourceFamilyKind::JsonWindows);
    limited.field = Some("limits".to_string());
    limited.windows = map(&[("five", "five_hour")]);
    limited.experimental = true;
    let meter = |status: &str| {
        let five =
            format!(r#""five":{{"percent":20,"resetsAt":1793000000000,"status":"{status}"}}"#);
        format!(r#"{{"limits":{{{five}}}}}"#)
    };
    let outcome = parse_source_output(&limited, &meter("ok"));
    let five = one(&outcome, "five_hour");
    assert_eq!(
        (five.used_percent, five.limited, five.experimental),
        (20.0, Some(false), true)
    );
    assert!(matches!(
        parse_source_output(&limited, &meter("other")),
        ParseOutcome::NoData
    ));
}

#[test]
fn edge_reset_credits_inputs() {
    for text in ["", "   "] {
        assert!(parse_reset_credits(text).is_none());
    }
    let zero = parse_reset_credits(&credits(r#"{"status":"available","expiresAt":0,"x":"S"}"#));
    assert_eq!(
        zero.map(|zero| (zero.available, zero.earliest_expires_at)),
        Some((1, Some(UNIX_EPOCH)))
    );
    let negative = parse_reset_credits(&credits(r#"{"status":"available","expiresAt":-10}"#));
    assert_eq!(
        negative.and_then(|credits| credits.earliest_expires_at),
        Some(before_epoch(10))
    );
    let wide = r#"{"status":"available","expiresAt":5,"title":"完全リセット"}"#;
    let wide = parse_reset_credits(&credits(wide)).and_then(|credits| credits.title);
    assert_eq!(wide.as_deref(), Some("完全リセット"));
    let a = r#"{"status":"available","expiresAt":7,"title":"a"}"#;
    let b = r#"{"status":"available","expiresAt":7,"title":"b"}"#;
    let same = parse_reset_credits(&credits(&format!("{a},{b}"))).expect("two credits");
    assert_eq!((same.available, same.earliest_expires_at), (2, Some(at(7))));
    assert_eq!(same.title.as_deref(), Some("a"));
}

#[test]
fn edge_reset_credit_title_bound() {
    for (length, kept) in [(59, 59), (60, 60), (61, 60)] {
        let title = "t".repeat(length);
        let credit = format!(r#"{{"status":"available","expiresAt":1,"title":"{title}"}}"#);
        let parsed = parse_reset_credits(&credits(&credit)).and_then(|credits| credits.title);
        assert_eq!(parsed.map(|title| title.chars().count()), Some(kept));
    }
}

#[test]
fn edge_normalize_read_binding() {
    let outcome = parse_source_output(&codex(), FX_RPC_GOOD);
    let all = list(&CODEX_W);
    for id in ["", "  ", "ビンディング"] {
        let read = normalize_read(&binding(id, "openai.codex"), &all, &outcome);
        assert!(
            read.windows
                .iter()
                .all(|row| row.quota.opaque_source_id == id)
        );
    }
    let own = normalize_read(&scoped(&[("codex", "m")]), &all, &outcome);
    assert_eq!(scopes(&own), [None, None]);
    let other = normalize_read(&scoped(&[("other", "m")]), &all, &outcome);
    assert_eq!(scopes(&other), [None, None]);
    let twice = normalize_read(
        &scoped(&[("codex", "first"), ("codex", "second")]),
        &all,
        &outcome,
    );
    assert_eq!(scopes(&twice), [None, None]);
}

#[test]
fn edge_normalize_read_windows_and_outcome() {
    let outcome = parse_source_output(&codex(), FX_RPC_GOOD);
    let none = read("bind-codex-a", &[], &outcome);
    assert!(matches!(none.completeness, ReadingCompleteness::Unknown));
    assert_eq!(none.windows.len(), 2);
    let odd = read(
        "bind-codex-a",
        &["", "  ", "週", "weekly", "weekly"],
        &outcome,
    );
    assert!(matches!(odd.completeness, ReadingCompleteness::Partial));
    assert_eq!(odd.missing, ["", "  ", "週"]);
    let extra = read("bind-codex-a", &["weekly"], &outcome);
    assert!(matches!(extra.completeness, ReadingCompleteness::Complete));
    assert_eq!(extra.windows.len(), 2);
    let empty = read("bind-codex-a", &CODEX_W, &ParseOutcome::Windows(Vec::new()));
    failed(&empty, "no_data", "parse");
    assert_eq!(empty.missing, CODEX_W);
    failed(
        &read("bind-codex-a", &CODEX_W, &ParseOutcome::NoData),
        "no_data",
        "parse",
    );
    let line = "P  Weekly 70% 2026-10-27T06:52:40Z";
    let duplicate = parse_source_output(&text(None), &format!("{line}\n{line}"));
    assert_eq!(
        read("bind-codex-a", &["weekly"], &duplicate).windows.len(),
        2
    );
}

#[test]
fn edge_parse_family_runtime_shapes() {
    for runtime in ["", "  ", "コード"] {
        let mut runtime_family = codex();
        runtime_family.runtime = runtime.to_string();
        let outcome = parse_source_output(&runtime_family, FX_RPC_GOOD);
        assert_eq!(rows(&outcome).len(), 2);
        assert!(rows(&outcome).iter().all(|row| row.runtime == runtime));
    }
}

#[test]
fn edge_parse_family_without_field() {
    let mut limited = family("example.limited", SourceFamilyKind::JsonWindows);
    limited.field = None;
    limited.windows = map(&[("five", "five_hour")]);
    let text = r#"{"limits":{"five":{"percent":20,"resetsAt":1793000000000,"status":"ok"}}}"#;
    assert!(matches!(
        parse_source_output(&limited, text),
        ParseOutcome::NoData
    ));
}

#[test]
fn edge_parse_family_duplicate_target() {
    let mut doubled = muse();
    doubled.windows = map(&[("window", "short"), ("w2", "short")]);
    let text = r#"{"allowance":{"window":{"usedPercent":10,"resetsAtMs":1793000000000},"w2":{"usedPercent":20,"resetsAtMs":1793000000000}}}"#;
    let outcome = parse_source_output(&doubled, text);
    assert_eq!(rows(&outcome).len(), 2);
    assert!(rows(&outcome).iter().all(|row| row.window == "short"));
}

#[test]
fn edge_normalize_windows_extra() {
    let outcome = parse_source_output(&codex(), FX_RPC_GOOD);
    let zero = read("bind-codex-a", &["0"], &outcome);
    assert_eq!(zero.windows.len(), 2);
    assert_eq!(zero.missing, ["0"]);
    assert!(matches!(zero.completeness, ReadingCompleteness::Partial));
    let extra = read("bind-codex-a", &["five_hour", "weekly", "bogus"], &outcome);
    assert_eq!(extra.windows.len(), 2);
    assert_eq!(extra.missing, ["bogus"]);
    assert!(matches!(extra.completeness, ReadingCompleteness::Partial));
    let unknown = read("bind-codex-a", &["bogus"], &outcome);
    assert_eq!(unknown.windows.len(), 2);
    assert_eq!(unknown.missing, ["bogus"]);
    assert!(matches!(unknown.completeness, ReadingCompleteness::Partial));
    let negative = read("bind-codex-a", &["-1"], &outcome);
    assert_eq!(negative.windows.len(), 2);
    assert_eq!(negative.missing, ["-1"]);
    assert!(matches!(
        negative.completeness,
        ReadingCompleteness::Partial
    ));
}

#[test]
fn edge_normalize_outcome_codes() {
    let all = list(&CODEX_W);
    for code in ["bogus_code", "query_failed_コード", "", "  ", "0", "-1"] {
        let outcome = ParseOutcome::QueryFailed(code.to_string());
        let read = normalize_read(&binding("bind-codex-a", "openai.codex"), &all, &outcome);
        assert!(read.windows.is_empty(), "{code}");
        assert!(
            matches!(read.reason, Some(ReadFailureReason::ReadFailure)),
            "{code}"
        );
        assert!(matches!(read.stage, Some(ReadStage::Query)), "{code}");
    }
}

#[test]
fn edge_normalize_binding_shapes() {
    let outcome = parse_source_output(&codex(), FX_RPC_GOOD);
    let all = list(&CODEX_W);
    let plain = normalize_read(&binding("bind-codex-a", "openai.codex"), &all, &outcome);
    assert_eq!(scopes(&plain), [None, None]);
    assert_eq!(plain.windows.len(), 2);
    let mut zero = binding("bind-codex-a", "openai.codex");
    zero.selected_at = UNIX_EPOCH;
    let zero = normalize_read(&zero, &all, &outcome);
    assert_eq!(zero.windows.len(), 2);
    let mut old = binding("bind-codex-a", "openai.codex");
    old.selected_at = before_epoch(1);
    let old = normalize_read(&old, &all, &outcome);
    assert_eq!(old.windows.len(), 2);
    let unknown = normalize_read(&binding("unknown-bind-9", "openai.codex"), &all, &outcome);
    assert_eq!(unknown.windows.len(), 2);
    assert!(
        unknown
            .windows
            .iter()
            .all(|row| row.quota.opaque_source_id == "unknown-bind-9")
    );
}

#[test]
fn edge_reset_credits_shapes() {
    for text in ["{}", "[]"] {
        assert!(parse_reset_credits(text).is_none(), "{text}");
    }
    assert!(parse_reset_credits(r#"{"id":1,"result":{}}"#).is_none());
}

#[test]
fn edge_select_family_runtime_names() {
    let families = [codex(), muse()];
    for runtime in ["0", "codex", "-1", "OPENAI.CODEX"] {
        assert!(select_family(&families, runtime).is_none(), "{runtime:?}");
    }
}

#[test]
fn edge_additional_family_shapes() {
    let mut empty = codex();
    empty.runtime = String::new();
    assert!(additional_family_parser(&empty).is_none());
    let mut blank = codex();
    blank.runtime = " ".to_string();
    assert!(additional_family_parser(&blank).is_none());
    let mut windows = codex();
    windows.windows = BTreeMap::new();
    assert!(additional_family_parser(&windows).is_none());
    let mut missing = family("example.limited", SourceFamilyKind::JsonWindows);
    missing.field = None;
    assert!(additional_family_parser(&missing).is_none());
    let mut monthly = muse();
    monthly.windows = map(&[("monthly", "monthly")]);
    assert!(additional_family_parser(&monthly).is_none());
    let mut unknown = codex();
    unknown.runtime = "unknown-9".to_string();
    assert!(additional_family_parser(&unknown).is_none());
    let mut wide = codex();
    wide.runtime = "コード".to_string();
    assert!(additional_family_parser(&wide).is_none());
    let mut doubled = muse();
    doubled.windows = map(&[("window", "short"), ("w2", "short")]);
    assert!(additional_family_parser(&doubled).is_none());
    let mut text_family = text(None);
    text_family.windows = map(&[("weekly", "weekly")]);
    assert!(additional_family_parser(&text_family).is_none());
}

#[test]
fn edge_select_family_list_cases() {
    assert!(select_family(&[codex()], "unknown").is_none());
    for runtime in ["", " ", "0", "-1", "コード"] {
        let mut family = codex();
        family.runtime = runtime.to_string();
        let selected = select_family(&[family], runtime).expect("family");
        assert_eq!(selected.runtime, runtime);
    }
    let mut family = codex();
    family.version = None;
    family.evidence.push("extra".to_string());
    let selected = select_family(&[family], "openai.codex").expect("family");
    assert_eq!(selected.version, None);
    assert_eq!(selected.evidence.last().map(String::as_str), Some("extra"));
}

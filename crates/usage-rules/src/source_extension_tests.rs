use crate::read_parse::{ParseOutcome, parse_source_output, select_family, source_families};
use wefton_contracts::usage_records::QuotaGroup;

fn read(runtime: &str, text: &str) -> ParseOutcome {
    let family = select_family(&source_families().unwrap(), runtime).unwrap();
    parse_source_output(&family, text)
}

// The form of a signed-in 1.5.30, with the vendor's ids left out.
const AGY: &str = r#"{"conversation_id":"","status":"SUCCESS","response":"x","num_turns":0,"command":{"name":"usage","data":{"description":"Within each group, models share a weekly limit and a 5-hour limit.","groups":[{"name":"Gemini Models","description":"Models within this group: Gemini Neon, Gemini Hydrogen, Orchestrator (Neon)","buckets":[{"id":"gemini-weekly","name":"Weekly Limit Remaining","window":"weekly","remaining_fraction":0.283858984708786,"reset_time":"2026-12-29T07:02:38Z"},{"id":"gemini-5h","name":"Five Hour Limit Remaining","window":"5h","remaining_fraction":1,"reset_time":"2026-12-24T13:03:21Z"}]},{"name":"Claude and GPT models","description":"Models within this group: Claude Opus 5.5, Claude Sonnet 5.5","buckets":[{"id":"3p-weekly","name":"Weekly Limit Remaining","window":"weekly","remaining_fraction":0,"reset_time":"2026-12-25T16:22:11Z"},{"id":"3p-5h","name":"Five Hour Limit Remaining","window":"5h","disabled":true,"remaining_fraction":1}]}]}}}"#;

#[test]
fn antigravity_gives_what_remains_per_group_of_models() {
    let ParseOutcome::Windows(rows) = read("google.agy", AGY) else {
        panic!("not read");
    };
    let seen: Vec<_> = rows
        .iter()
        .map(|row| (row.pool.as_str(), row.window.as_str(), row.used_percent))
        .collect();
    assert_eq!(
        seen,
        [
            ("gemini", "weekly", 100.0 - 0.283858984708786 * 100.0),
            ("gemini", "five_hour", 0.0),
            ("3p", "weekly", 100.0),
        ]
    );
    let group = |at: usize| QuotaGroup {
        pool: rows[at].pool.clone(),
        model_scope: rows[at].model_scope.clone(),
    };
    for (model, gemini, claude) in [
        ("gemini-4-neon", true, false),
        ("gemini-4-hydrogen", true, false),
        ("claude-opus-5-5", false, true),
        ("claude-sonnet-5-5", false, true),
        // A model no group names is held by neither.
        ("gpt-oss-20b", false, false),
    ] {
        assert_eq!(group(0).applies_to(Some(model)), gemini, "{model}");
        assert_eq!(group(2).applies_to(Some(model)), claude, "{model}");
    }
    assert!(!group(2).applies_to(None));
}

/// The bytes of `antigravity usage --output-format json` 1.5.30, signed
/// in (conversation id empty, no secrets): two pools
/// with different resets, the 5-hour bucket of the used-up pool disabled.
const AGY_REAL: &str = include_str!("../tests/it/fixtures/agy_usage_real_1_5_30.json");

#[test]
fn antigravity_real_bytes_read_two_pools_with_their_resets() {
    let ParseOutcome::Windows(rows) = read("google.agy", AGY_REAL) else {
        panic!("not read: {:?}", read("google.agy", AGY_REAL));
    };
    let seen: Vec<_> = rows
        .iter()
        .map(|row| {
            (
                row.pool.as_str(),
                row.window.as_str(),
                row.used_percent,
                row.resets_at,
            )
        })
        .collect();
    let at = |secs: u64| std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
    assert_eq!(seen.len(), 3);
    assert_eq!((seen[0].0, seen[0].1), ("gemini", "weekly"));
    assert!((seen[0].2 - 91.19689166545868).abs() < 1e-9);
    assert_eq!(seen[0].3, at(1_798_527_758));
    assert_eq!((seen[1].0, seen[1].1), ("gemini", "five_hour"));
    assert!((seen[1].2 - 0.57173371315002).abs() < 1e-9);
    assert_eq!(seen[1].3, at(1_798_443_137));
    // The used-up pool: nothing left, a later reset, no five-hour row.
    assert_eq!((seen[2].0, seen[2].1), ("3p", "weekly"));
    assert_eq!(seen[2].2, 100.0);
    assert_eq!(rows[2].remaining_percent, 0.0);
    assert_eq!(seen[2].3, at(1_798_820_682));
    assert_ne!(seen[0].3, seen[2].3);
    assert!(
        rows[0]
            .model_scope
            .as_deref()
            .unwrap()
            .contains("Gemini Neon")
    );
    assert!(
        rows[2]
            .model_scope
            .as_deref()
            .unwrap()
            .contains("Claude Opus 5.5")
    );
}

#[test]
fn an_answer_that_is_not_one_is_never_nought() {
    for text in [
        "",
        "Error: not signed in",
        r#"{"status":"ERROR","error":"x"}"#,
        r#"{"status":"SUCCESS","command":{"data":{"groups":[]}}}"#,
    ] {
        assert!(
            !matches!(read("google.agy", text), ParseOutcome::Windows(_)),
            "{text}"
        );
    }
}

#[test]
fn grok_tells_percent_and_reset_and_its_failures_have_names() {
    let good = r#"{"status":"ok","plan":"Plus","period":"weekly","usedPercent":0.0,"resetsAt":"2026-12-30T19:11:32Z","payAsYouGo":{"mode":"unlimited","usedCents":0},"partialFailure":null}"#;
    let ParseOutcome::Windows(rows) = read("xai.grok", good) else {
        panic!("not read");
    };
    assert_eq!(
        (rows[0].window.as_str(), rows[0].used_percent),
        ("weekly", 0.0)
    );
    for (text, code) in [
        (
            good.replace("\"partialFailure\":null", "\"partialFailure\":\"billing\""),
            "partial_failure",
        ),
        (good.replace("\"ok\"", "\"error\""), "status_not_ok"),
        (
            "Usage limits are managed by your team.".into(),
            "managed_by_team",
        ),
    ] {
        assert_eq!(
            read("xai.grok", &text),
            ParseOutcome::QueryFailed(code.into()),
            "{text}"
        );
    }
}

fn billing(runtime: &str, text: &str) -> Option<String> {
    let family = select_family(&source_families().unwrap(), runtime).unwrap();
    crate::answers::read_answer(&family, text).ok()?.billing
}

fn copilot_answer(version: u32, premium: &str) -> String {
    let frame = |body: String| format!("Content-Length: {}\r\n\r\n{body}", body.len());
    frame(format!(
        r#"{{"jsonrpc":"2.0","id":1,"result":{{"message":"pong","protocolVersion":{version}}}}}"#
    )) + &frame(format!(
        r#"{{"jsonrpc":"2.0","id":2,"result":{{"quotaSnapshots":{{"chat":{{"isUnlimitedEntitlement":true,"remainingPercentage":100}},"premium_interactions":{premium}}}}}}}"#
    ))
}

fn premium_of(date: &str, paid: bool) -> String {
    format!(
        r#"{{"isUnlimitedEntitlement":false,"entitlementRequests":1500,"usedRequests":1254,"overageAllowedWithExhaustedQuota":{paid},"remainingPercentage":16.4,"resetDate":"{date}"}}"#
    )
}

#[test]
fn copilot_counts_premium_requests_and_says_when_overage_costs() {
    for date in [
        "2027-01-01T00:00:00.000Z",
        "2027-01-01T00:00:00Z",
        "2027-01-01T00:00:00",
        "2027-01-01T08:00:00+08:00",
    ] {
        let answer = copilot_answer(4, &premium_of(date, false));
        let ParseOutcome::Windows(rows) = read("github.copilot", &answer) else {
            panic!("{date}: {:?}", read("github.copilot", &answer));
        };
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].pool, "premium requests");
        assert!((rows[0].used_percent - 83.6).abs() < 1e-9);
        assert_eq!(
            rows[0].resets_at,
            std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_798_761_600),
            "{date}"
        );
        assert_eq!(billing("github.copilot", &answer).as_deref(), Some("off"));
    }
    let paid = copilot_answer(4, &premium_of("2027-01-01T00:00:00Z", true));
    assert_eq!(billing("github.copilot", &paid).as_deref(), Some("overage"));
}

/// The `premium_interactions` of `account.getQuota` (`copilot --server
/// --stdio` 1.0.127), word for word: 2026-12-28 10:44:53 (1256 of 1500
/// used) and at 100 % (1500 of 1500).
const COPILOT_BEFORE: &str = r#"{"isUnlimitedEntitlement": false, "entitlementRequests": 1500, "usedRequests": 1256, "usageAllowedWithExhaustedQuota": false, "overage": 0, "overageAllowedWithExhaustedQuota": false, "remainingPercentage": 16.3, "resetDate": "2027-01-01T00:00:00.000Z", "hasQuota": true, "tokenBasedBilling": true, "overageEntitlement": 0}"#;
const COPILOT_EMPTY: &str = r#"{"isUnlimitedEntitlement": false, "entitlementRequests": 1500, "usedRequests": 1500, "usageAllowedWithExhaustedQuota": false, "overage": 0, "overageAllowedWithExhaustedQuota": false, "remainingPercentage": 0, "resetDate": "2027-01-01T00:00:00.000Z", "hasQuota": false, "tokenBasedBilling": true, "overageEntitlement": 0}"#;

#[test]
fn copilot_quota_samples_read_with_their_full_field_set() {
    let reset = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_798_761_600);
    for (premium, used) in [(COPILOT_BEFORE, 83.7), (COPILOT_EMPTY, 100.0)] {
        let answer = copilot_answer(4, premium);
        let ParseOutcome::Windows(rows) = read("github.copilot", &answer) else {
            panic!("not read: {:?}", read("github.copilot", &answer));
        };
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].pool, "premium requests");
        assert_eq!(rows[0].window, "monthly");
        assert!((rows[0].used_percent - used).abs() < 1e-9);
        assert_eq!(rows[0].resets_at, reset);
        assert_eq!(billing("github.copilot", &answer).as_deref(), Some("off"));
    }
}

#[test]
fn copilot_unlimited_or_of_another_form_is_never_nought() {
    let good = premium_of("2027-01-01T00:00:00Z", false);
    let unlimited = copilot_answer(4, r#"{"isUnlimitedEntitlement":true}"#);
    assert_eq!(
        read("github.copilot", &unlimited),
        ParseOutcome::Windows(vec![])
    );
    for (answer, code) in [
        (copilot_answer(5, &good), "not_readable_by_this_version"),
        (
            copilot_answer(4, "{}"),
            "not_readable:isUnlimitedEntitlement",
        ),
        ("Method not found".into(), "not_readable_by_this_version"),
    ] {
        assert_eq!(
            read("github.copilot", &answer),
            ParseOutcome::QueryFailed(code.into()),
            "{answer}"
        );
    }
}

#[test]
fn what_copilot_is_asked_is_framed_by_its_length() {
    let family = select_family(&source_families().unwrap(), "github.copilot").unwrap();
    let mut rest = family.stdin[0].as_str();
    let mut methods = Vec::new();
    while let Some((head, body)) = rest.split_once("\r\n\r\n") {
        let length: usize = head.trim_start_matches("Content-Length: ").parse().unwrap();
        methods.push(body[..length].contains("account.getQuota"));
        rest = &body[length..];
    }
    assert_eq!(methods, [false, true]);
    assert!(rest.is_empty());
}

#[test]
fn a_group_is_known_by_its_ids_then_its_models_never_by_its_text() {
    let pools = |text: &str| {
        let ParseOutcome::Windows(rows) = read("google.agy", text) else {
            panic!("not read: {text}");
        };
        rows.into_iter().map(|row| row.pool).collect::<Vec<_>>()
    };
    let reworded = AGY
        .replace("\"Gemini Models\"", "\"Other words\"")
        .replace("\"Claude and GPT models\"", "\"\"");
    assert_eq!(pools(&reworded), pools(AGY));
    let without_ids = AGY.replace("\"id\":", "\"was\":");
    assert_eq!(pools(&without_ids)[2], "Claude Opus 5.5|Claude Sonnet 5.5");
}

#[test]
fn b338_grok_usage_escapes_control_chars_and_newlines() {
    let secret = concat!("s", "k-", "0123456789abcdefghijklmnopqrstuvwxyz012345");
    let payload = format!(
        r#"{{"status":"ok","plan":"pro\u001b[2J","period":"weekly","usedPercent":12.5,"resetsAt":"2026-12-30T19:11:32Z","payAsYouGo":{{"mode":"on\nFORGED {secret}","usedCents":0}},"partialFailure":null}}"#
    );
    let usage = super::parse_grok_usage(&payload).expect("parsed grok usage");
    assert!(
        !usage.pay_as_you_go_mode.contains('\n'),
        "B338: raw newline in pay_as_you_go_mode: {:?}",
        usage.pay_as_you_go_mode
    );
    assert!(
        !usage.plan.contains('\x1b'),
        "B338: raw ESC in plan: {:?}",
        usage.plan
    );
    assert!(
        !usage.pay_as_you_go_mode.contains(secret),
        "B338: secret leaked in pay_as_you_go_mode: {:?}",
        usage.pay_as_you_go_mode
    );
}

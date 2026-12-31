//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use crate::harness;
use std::time::{Duration, UNIX_EPOCH};
use wefton_usage_rules::read_parse::{ParseOutcome, select_family, source_families};
use wefton_usage_rules::source_extension::{
    GROK_HOLD_THRESHOLD, grok_billing_notice_key, grok_hold, parse_grok_usage,
};

const PROJECT: &str = "project_6123456789abcdef0123456789abcdef";

#[test]
fn o7_codex_family_metadata_through_registry() {
    let h = harness::Prod::new();
    h.seed_project(PROJECT);
    let families = source_families().unwrap();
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
    let codex = select_family(&families, "openai.codex").unwrap();
    assert_eq!(
        (codex.label.as_str(), codex.command.as_str()),
        ("codex", "codex")
    );
}

#[test]
fn o7_muse_schema_v1_windows_through_registry() {
    let h = harness::Prod::new();
    h.seed_project(PROJECT);
    let family = select_family(&source_families().unwrap(), "meta.muse").unwrap();
    let output = r#"{"schemaVersion":1,"window":{"usedPercent":0,"resetsAtMs":1796381270000},"weekly":{"usedPercent":0,"resetsAtMs":1796381270000}}"#;
    let ParseOutcome::Windows(rows) =
        wefton_usage_rules::read_parse::parse_source_output(&family, output)
    else {
        panic!("expected windows")
    };
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|row| row.used_percent == 0.0));
}

#[test]
fn o7_grok_billing_hold_through_registry() {
    let h = harness::Prod::new();
    h.seed_project(PROJECT);
    let family = select_family(&source_families().unwrap(), "xai.grok").unwrap();
    assert_eq!(family.args, ["usage", "--json"]);
    let plain = r#"{"status":"active","plan":"pro","period":"monthly","usedPercent":2.4038,"resetsAt":"2026-12-02T19:11:32Z","payAsYouGo":{"mode":"unlimited","usedCents":0}}"#;
    let usage = parse_grok_usage(plain).unwrap();
    assert_eq!(usage.used_percent, 2.4038);
    assert_eq!(usage.used_cents, 0);
    let now = UNIX_EPOCH + Duration::from_secs(10000);
    assert!(!grok_hold(Some(&usage), now, now, GROK_HOLD_THRESHOLD));
    assert!(grok_billing_notice_key(&usage, "default").is_none());
    let billed = r#"{"status":"active","plan":"pro","period":"monthly","usedPercent":2.4038,"resetsAt":"2026-12-02T19:11:32Z","payAsYouGo":{"mode":"unlimited","usedCents":125}}"#;
    let billed_usage = parse_grok_usage(billed).unwrap();
    assert_eq!(billed_usage.used_cents, 125);
    assert!(grok_hold(
        Some(&billed_usage),
        now,
        now,
        GROK_HOLD_THRESHOLD
    ));
    assert!(grok_billing_notice_key(&billed_usage, "default").is_some());
}

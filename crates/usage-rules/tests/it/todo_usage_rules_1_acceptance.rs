//! ACCEPTANCE:

use wefton_usage_rules::{digest_view, estimate};

#[test]
fn todo_usage_rules_fields_order() {
    use digest_view::DigestField::*;
    assert_eq!(
        digest_view::digest_fields(),
        vec![QuotaRows, Tokens, Eligibility, Unused, PendingDigestIds]
    );
}

#[test]
fn todo_usage_rules_escape_line_injection() {
    let escaped = digest_view::escape_value("safe\nother\r\nrecord");
    assert!(!escaped.contains(['\n', '\r']));
    assert!(escaped.contains("safe"));
}

#[test]
fn todo_usage_rules_display_round() {
    assert_eq!(digest_view::display_round(1.125), 1.13);
    assert_eq!(digest_view::display_round(-1.125), -1.13);
    assert_eq!(digest_view::display_round(1.234), 1.23);
}

#[test]
fn todo_usage_rules_empty_pool_catalog() {
    assert!(estimate::estimated_pools().is_empty());
}

#[test]
fn todo_usage_rules_presentation_lead() {
    assert_eq!(
        wefton_usage_rules::pacing_keys::presentation_lead_minutes(),
        60
    );
}

#[test]
fn todo_usage_rules_presentation_deadline() {
    use std::time::{Duration, UNIX_EPOCH};
    assert_eq!(
        wefton_usage_rules::pacing_keys::latest_presentation_at(
            UNIX_EPOCH + Duration::from_secs(86_500)
        ),
        UNIX_EPOCH + Duration::from_secs(82_900)
    );
}

#[test]
fn todo_usage_rules_legacy_identity() {
    use wefton_contracts::usage_outcome_records::UsageNoticeKey;
    assert_eq!(
        wefton_usage_rules::pacing_keys::legacy_key("opaque"),
        UsageNoticeKey::Legacy {
            identity: "opaque".into()
        }
    );
}

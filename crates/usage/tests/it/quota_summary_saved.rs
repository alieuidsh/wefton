#[allow(dead_code)]
#[path = "common/read_state_fakes.rs"]
pub(super) mod fakes;
use std::time::{Duration, UNIX_EPOCH};
use wefton_contracts::usage_records::{MeasurementBasis, ReadingCompleteness, ResetSemantics};
use wefton_usage::read_state::{read_state, record_read};
use wefton_usage_rules::read_parse::{NormalizedRead, NormalizedWindow};

fn saved_summary(empty_source: bool) -> String {
    let state = fakes::FakePorts::working();
    let binding = fakes::binding("p", "runtime", "source");
    let input = NormalizedRead {
        windows: vec![NormalizedWindow {
            quota: fakes::quota("p", "runtime", "source", "pool", "weekly"),
            used_percent: Some(42.0),
            remaining_percent: Some(58.0),
            reset_at_utc: Some(UNIX_EPOCH + Duration::from_secs(86400)),
            reset_semantics: ResetSemantics::Unknown,
            basis: MeasurementBasis::Measured,
        }],
        completeness: ReadingCompleteness::Complete,
        missing: vec![],
        reason: None,
        stage: None,
    };
    record_read(&read_state(state.clone()), &binding, &input, UNIX_EPOCH).unwrap();
    let mut query = binding;
    if empty_source {
        query.opaque_source_binding.clear();
    }
    wefton_usage::quota_summary::saved_quota(state, &[query])
}
#[test]
fn saved_quota_with_populated_source() {
    assert_eq!(
        saved_summary(false),
        "runtime used 42% reset 1970-01-02T00:00:00.000Z"
    );
}
#[test]
fn saved_quota_with_empty_source() {
    assert_eq!(
        saved_summary(true),
        "runtime used 42% reset 1970-01-02T00:00:00.000Z"
    );
}
#[test]
fn quota_lines_per_runtime_with_pace() {
    let state = fakes::FakePorts::working();
    let mut paced = fakes::binding("p", "rt-paced", "source");
    paced.statuses.insert("pace".into(), "on track".into());
    let input = NormalizedRead {
        windows: vec![NormalizedWindow {
            quota: fakes::quota("p", "rt-paced", "source", "pool", "weekly"),
            used_percent: Some(42.0),
            remaining_percent: Some(58.0),
            reset_at_utc: Some(UNIX_EPOCH + Duration::from_secs(86400)),
            reset_semantics: ResetSemantics::Unknown,
            basis: MeasurementBasis::Measured,
        }],
        completeness: ReadingCompleteness::Complete,
        missing: vec![],
        reason: None,
        stage: None,
    };
    record_read(&read_state(state.clone()), &paced, &input, UNIX_EPOCH).unwrap();
    let bare = fakes::binding("p", "rt-bare", "source");
    assert_eq!(
        wefton_usage::quota_summary::quota_lines(state, &[paced, bare]),
        "rt-bare unknown\nrt-paced used 42% reset 1970-01-02T00:00:00.000Z pace on track"
    );
}
#[test]
fn quota_lines_empty_without_bindings() {
    let state = fakes::FakePorts::working();
    assert_eq!(wefton_usage::quota_summary::quota_lines(state, &[]), "");
}

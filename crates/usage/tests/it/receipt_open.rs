#![allow(dead_code)]
#[allow(unused_imports)]
#[path = "../../../lifecycle/tests/it/u_c4_n01_og_lifecycle_support/mod.rs"]
mod ports;
use crate::read_state_fakes;

use std::time::{Duration, UNIX_EPOCH};
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_state_ports::store::StorePort;
use wefton_usage::accounting::{
    ReceiptOpenRequest, ReceiptOutcome, ReceiptPurpose, open_receipt, receipt_store,
};

fn request() -> ReceiptOpenRequest {
    ReceiptOpenRequest {
        project_id: "project".into(),
        agent_id: "agent".into(),
        attempt_id: Some("attempt".into()),
        collector_instance_id: None,
        purpose: ReceiptPurpose::Task,
        started_at: Some(UNIX_EPOCH + Duration::from_secs(100)),
        task_id: None,
        run_id: None,
        request_id: None,
        runtime: Some("runtime".into()),
        host_id: None,
        session_id: None,
        turn_id: None,
    }
}

#[test]
fn open_and_finish_persist_one_attempt_with_a_closed_revision() {
    let ports = read_state_fakes::FakePorts::working();
    let store = receipt_store(ports.clone());
    let writer = open_receipt(&store, &request(), &ports::RecordingClock::default()).unwrap();
    let closed = writer
        .finish(
            ReceiptOutcome::Success,
            UNIX_EPOCH + Duration::from_secs(101),
        )
        .unwrap();
    assert_eq!(closed.revision, 1);
    assert_eq!(closed.ended_at, Some(UNIX_EPOCH + Duration::from_secs(101)));
    let rows = ports.store.list("accounting-receipts", &|_| true).unwrap();
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter()
            .all(|row| row.fields.get("attempt_id") == Some(&JsonValue::String("attempt".into())))
    );
    assert_eq!(
        rows[1].fields.get("outcome"),
        Some(&JsonValue::String("success".into()))
    );
    assert!(
        writer
            .finish(
                ReceiptOutcome::Failed,
                UNIX_EPOCH + Duration::from_secs(102)
            )
            .is_err()
    );
}

#[test]
fn duplicate_attempt_is_refused_without_changing_the_first() {
    let ports = read_state_fakes::FakePorts::working();
    let store = receipt_store(ports.clone());
    let _writer = open_receipt(&store, &request(), &ports::RecordingClock::default()).unwrap();
    let err = match open_receipt(&store, &request(), &ports::RecordingClock::default()) {
        Ok(_) => panic!("duplicate accepted"),
        Err(err) => err,
    };
    assert_eq!(err.code, ErrorCode::Conflict);
    assert_eq!(
        ports
            .store
            .list("accounting-receipts", &|_| true)
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn unavailable_store_refuses_dispatch() {
    let store = receipt_store(read_state_fakes::FakePorts::broken());
    let err = match open_receipt(&store, &request(), &ports::RecordingClock::default()) {
        Ok(_) => panic!("unavailable store accepted"),
        Err(err) => err,
    };
    assert_eq!(err.code, ErrorCode::IoError);
    assert_eq!(
        err.details.get("reason"),
        Some(&JsonValue::String("accounting_receipt_unavailable".into()))
    );
}

#[test]
fn missing_start_time_uses_the_injected_clock() {
    use std::sync::atomic::Ordering;
    let ports = read_state_fakes::FakePorts::working();
    let store = receipt_store(ports);
    let clock = ports::RecordingClock::default();
    let mut input = request();
    input.started_at = None;
    let writer = open_receipt(&store, &input, &clock).unwrap();
    assert_eq!(writer.receipt().started_at, UNIX_EPOCH);
    assert_eq!(clock.0.load(Ordering::SeqCst), 1);
}

#[test]
fn token_snapshot_prefers_latest_revision_and_never_assumes_zero() {
    use wefton_contracts::usage_records::TokenIntervalCoverage;
    use wefton_feature_ports::usage_reading::TokenSource;
    use wefton_foundation::core_error::JsonNumber;
    let ports = read_state_fakes::FakePorts::working();
    let source = receipt_store(ports.clone());
    assert_eq!(
        source.snapshot("project").unwrap().coverage,
        TokenIntervalCoverage::Unavailable
    );
    let mut req = request();
    req.purpose = ReceiptPurpose::Compaction;
    req.task_id = Some("task".into());
    req.turn_id = Some("original".into());
    let writer = open_receipt(&source, &req, &ports::RecordingClock::default()).unwrap();
    let open = source.snapshot("project").unwrap();
    assert_eq!(open.coverage, TokenIntervalCoverage::Partial);
    assert_eq!(open.contributions.len(), 1);
    assert_eq!(open.contributions[0].counters.input_count, None);
    assert!(open.reasons.iter().any(|r| r == "attempt_open"));
    let text = |s: &str| JsonValue::String(s.to_owned());
    let n = |count| JsonValue::Number(JsonNumber::Unsigned(count));
    let observation = JsonValue::Object(
        [
            ("contract_id".into(), text("codex-thread-token-usage")),
            ("key".into(), text("native-compaction")),
            ("scope".into(), text("turn")),
            ("kind".into(), text("tokens")),
            ("completeness".into(), text("partial")),
            (
                "counts".into(),
                JsonValue::Object(
                    [
                        ("input".into(), n(7)),
                        ("output".into(), n(3)),
                        ("total".into(), n(10)),
                    ]
                    .into(),
                ),
            ),
        ]
        .into(),
    );
    writer.observe(&observation).unwrap();
    let interrupted = source.snapshot("project").unwrap();
    assert_eq!(interrupted.contributions[0].counters.total_count, Some(10));
    assert!(interrupted.reasons.iter().any(|r| r == "attempt_open"));
    writer.observe(&observation).unwrap();
    writer
        .finish(
            ReceiptOutcome::Success,
            UNIX_EPOCH + Duration::from_secs(110),
        )
        .unwrap();
    let finished = source.snapshot("project").unwrap();
    assert_eq!(finished.coverage, TokenIntervalCoverage::Partial);
    assert!(!finished.reasons.iter().any(|r| r == "attempt_open"));
    assert_eq!(finished.contributions.len(), 1);
    let row = &finished.contributions[0];
    assert_eq!(row.turn_id, "original");
    assert_eq!(row.task_id.as_deref(), Some("task"));
    assert_eq!(row.counters.total_count, Some(10));
    assert_eq!(row.counters.cache_read_count, None);
    assert!(source.snapshot("another").unwrap().contributions.is_empty());
    assert_eq!(
        source.snapshot("project").unwrap().contributions,
        finished.contributions
    );
}

#[test]
fn token_snapshot_rejects_a_prefix_when_the_receipt_scan_exceeds_its_cap() {
    use wefton_feature_ports::usage_reading::TokenSource;
    let ports = read_state_fakes::FakePorts::working();
    let source = receipt_store(ports.clone());
    let _open = open_receipt(&source, &request(), &ports::RecordingClock::default()).unwrap();
    for i in 0..10_000 {
        ports
            .store
            .insert(
                "accounting-receipts",
                &wefton_state_ports::store::InsertRecord {
                    id: format!("z{i}"),
                    fields: Default::default(),
                },
            )
            .unwrap();
    }
    let read = wefton_usage::accounting::read_receipts(&source, "project").unwrap();
    assert!(read.receipts.is_empty());
    assert!(
        read.diagnostics
            .iter()
            .any(|reason| reason == "scan_entry_limit")
    );
    let snapshot = source.snapshot("project").unwrap();
    assert!(snapshot.contributions.is_empty());
    assert!(
        snapshot
            .reasons
            .iter()
            .any(|reason| reason == "scan_entry_limit")
    );
}

#[test]
fn shared_compaction_has_all_owners_even_before_the_host_writes_the_end() {
    use wefton_feature_ports::usage_reading::TokenSource;
    use wefton_usage::accounting::{compaction_succeeded, open_receipt_with_tasks};
    let source = receipt_store(read_state_fakes::FakePorts::working());
    let mut req = request();
    req.purpose = ReceiptPurpose::Compaction;
    req.request_id = Some("original".into());
    let tasks = ["second".into(), "first".into(), "first".into()];
    let writer =
        open_receipt_with_tasks(&source, &req, &tasks, &ports::RecordingClock::default()).unwrap();
    let read = source.snapshot("project").unwrap();
    assert_eq!(read.contributions.len(), 1);
    assert_eq!(read.contributions[0].task_id, None);
    assert_eq!(writer.receipt().contributors, ["first", "second"]);
    assert_eq!(writer.receipt().revision, 0);
    writer
        .finish(
            ReceiptOutcome::Success,
            UNIX_EPOCH + Duration::from_secs(110),
        )
        .unwrap();
    assert!(compaction_succeeded(&source, &req));
    assert!(
        open_receipt_with_tasks(&source, &req, &tasks, &ports::RecordingClock::default()).is_err()
    );
    assert_eq!(source.snapshot("project").unwrap().contributions.len(), 1);
}

#[test]
fn revisions_of_another_attempt_do_not_relabel_the_same_turn() {
    use wefton_feature_ports::usage_reading::TokenSource;
    let source = receipt_store(read_state_fakes::FakePorts::working());
    let mut req = request();
    req.turn_id = Some("same-turn".into());
    let clock = ports::RecordingClock::default();
    let _first = open_receipt(&source, &req, &clock).unwrap();
    req.attempt_id = Some("other".into());
    let second = open_receipt(&source, &req, &clock).unwrap();
    let label = || {
        let snapshot = source.snapshot("project").unwrap();
        assert_eq!(snapshot.contributions.len(), 1);
        snapshot.contributions[0].contribution_id.clone()
    };
    let before = label();
    second.mark_degraded("missing").unwrap();
    assert_eq!(label(), before);
}

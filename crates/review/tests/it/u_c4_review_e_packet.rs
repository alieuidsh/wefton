use wefton_review::review::packet::{
    no_historical_constraints_payload, no_worker_report_payload, packet_build_deadline_ms,
    packet_payload_files,
};

#[test]
fn p2_packet_payload_files_exact_list() {
    let got = packet_payload_files();
    assert_eq!(
        got,
        vec![
            "brief.md".to_string(),
            "worker-report.md".to_string(),
            "diff".to_string(),
            "constraints.md".to_string(),
        ]
    );
}

#[test]
fn p2_packet_no_worker_report_bytes() {
    let got = no_worker_report_payload();
    assert_eq!(got, b"NO_WORKER_REPORT: adhoc_review\n".as_slice());
}

#[test]
fn p2_packet_no_historical_constraints_bytes() {
    let got = no_historical_constraints_payload();
    assert_eq!(
        got,
        b"NO_HISTORICAL_CONSTRAINTS_CAPTURED: existing_task_legacy\n".as_slice()
    );
}

#[test]
fn p2_packet_build_deadline_is_60_seconds() {
    assert_eq!(packet_build_deadline_ms(), 60_000);
}

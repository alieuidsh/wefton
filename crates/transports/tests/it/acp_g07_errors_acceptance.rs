//! ACCEPTANCE:
use wefton_transports::acp_driver::initialize_failure_subreason;

#[test]
fn initialize_failure_subreasons() {
    assert_eq!(
        initialize_failure_subreason(Some("process_exited"), true),
        Some("exited_before_initialize")
    );
    assert_eq!(
        initialize_failure_subreason(Some("timeout"), true),
        Some("initialize_timeout")
    );
    assert_eq!(
        initialize_failure_subreason(Some("malformed_line"), true),
        Some("stdout_not_jsonrpc")
    );
    assert_eq!(
        initialize_failure_subreason(None, false),
        Some("no_protocol_version")
    );
    assert_eq!(initialize_failure_subreason(None, true), None);
}

#[test]
fn auth_error_reason() {
    use wefton_transports::acp_driver::auth_error_reason;
    assert_eq!(auth_error_reason(Some(-32000)), Some("acp_auth_required"));
    assert_eq!(auth_error_reason(Some(-32602)), None);
    assert_eq!(auth_error_reason(None), None);
}

#[test]
fn version_range_check() {
    use wefton_transports::acp_manifest::{embedded_manifests, version_supported};
    let m = &embedded_manifests()[0];
    assert!(version_supported(m, "0.170.0").is_ok());
    let err = version_supported(m, "not-a-version").unwrap_err();
    assert_eq!(err.reason, "runtime_version_unsupported");
}

#[test]
fn seeded_sequence_invariants() {
    use wefton_transports::acp_driver::{auth_error_reason, initialize_failure_subreason};
    // Seeded LCG sequence over error-classification inputs: every result
    // must be one of the stable reasons (invariant: no invented reasons,
    // no panics on any input).
    let allowed = [
        "exited_before_initialize",
        "initialize_timeout",
        "stdout_not_jsonrpc",
        "no_protocol_version",
    ];
    let mut state: u64 = 0x5eed_2026_1219;
    let mut next = move || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (state >> 33) as u32
    };
    let reasons = [
        Some("process_exited"),
        Some("timeout"),
        Some("malformed_line"),
        Some("bogus"),
        None,
    ];
    for _ in 0..200 {
        let reason = reasons[(next() % 5) as usize];
        let present = next() % 2 == 0;
        if let Some(sub) = initialize_failure_subreason(reason, present) {
            assert!(allowed.contains(&sub), "unexpected subreason {sub}");
        }
        let code = [Some(-32000), Some(-32602), Some(0), None][(next() % 4) as usize];
        assert_eq!(auth_error_reason(code).is_some(), code == Some(-32000));
    }
}

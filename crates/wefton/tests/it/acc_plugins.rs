//! ACCEPTANCE:

#[cfg(target_os = "linux")]
use crate::harness;

#[cfg(target_os = "linux")]
#[test]
#[rustfmt::skip]
fn plugins_example_routes_registered_runtime() {
    let h = harness::Prod::new();
    let transports = h.runtime_transports();
    // With `test-runtime`, the production composition also appends the
    // test.stub router; the default registry order stays exact.
    let expected_len = if cfg!(feature = "test-runtime") { 6 } else { 5 };
    assert_eq!(transports.len(), expected_len, "registered runtime routers (Codex, Muse, Grok, pi, Copilot[, test.stub])");
    assert_eq!(h.routed_runtime_id("openai.codex").expect("production routing selects"), "openai.codex");
    assert!(h.routed_runtime_id("other.plugin").is_err(), "unknown runtime is refused");
}

#[cfg(target_os = "linux")]
#[test]
fn plugin_registry_registration_and_routing_through_production() {
    let h = harness::Prod::new();
    let transports = h.runtime_transports();
    let ids: Vec<&str> = transports.iter().filter_map(|t| t.runtime_id()).collect();
    let mut expected = vec![
        "openai.codex",
        "meta.muse",
        "xai.grok",
        "pi.pi",
        "github.copilot",
    ];
    // Under test-runtime the composed list also carries the test stub router.
    if cfg!(feature = "test-runtime") {
        expected.push(wefton_transports::test_stub::TEST_STUB_RUNTIME_ID);
    }
    assert_eq!(
        ids, expected,
        "registry registered Codex, Muse, Grok, pi and Copilot / 已註冊 Codex、Muse、Grok、pi 與 Copilot 工廠"
    );
    let selected =
        wefton_sessions::session_command::transport_map::select(&transports, "openai.codex")
            .expect("production routing selects the registered router");
    assert!(
        std::ptr::eq(selected, transports[0].as_ref()),
        "routing returns the registered router"
    );
    let error = h
        .routed_runtime_id("other.plugin")
        .expect_err("unknown runtime is refused");
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::NotFound
    );
    assert_eq!(
        error.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "runtime_transport_missing".into()
        )),
        "production routing refusal reason"
    );
}

#[cfg(windows)]
#[test]
fn windows_registered_runtime_routes() {
    crate::sr_rp_03_acceptance::assert_windows_routes();
}

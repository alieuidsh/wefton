//! ACCEPTANCE:

#[cfg(not(feature = "test-runtime"))]
#[test]
fn unrecognized_runtime_is_refused_before_transport_preflight() {
    super::auto_testrt_default::assert_unknown_stub_refused(Some("test.stub"));
}

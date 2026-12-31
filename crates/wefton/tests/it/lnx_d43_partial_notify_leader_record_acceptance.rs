//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use crate::harness::review_loop::*;
use crate::u_role_research_report::host_fixture;
use std::sync::Arc;

fn temp_root() -> Root {
    Root(tempfile::tempdir().unwrap())
}

#[test]
fn l43_acceptance_expired_lease_partial_notifies_leader_of_record() {
    use wefton_foundation::core_error::JsonValue;
    let root = temp_root();
    let fs =
        Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap());
    let reply = "No checks ran.\nTASK_REPORT t1: PARTIAL no toolchain\n  CHECK cargo: exit 127";
    let outcome = host_fixture::research_production_report_turns_with_leader(
        fs,
        root.path().to_path_buf(),
        "worker",
        "t1",
        &[reply.into()],
        crate::u_role_research_report::production_report_sink,
        host_fixture::PartialLeaderState {
            acquire: true,
            expire_before_first: true,
            reacquire_after_first: false,
        },
    );
    assert_eq!(outcome.settled_replies, [reply]);
    let [JsonValue::Object(notice)] = &outcome.partial_notices[..] else {
        panic!(
            "expired lease must still send one notice to the leader of record: {:?}",
            outcome.partial_notices
        );
    };
    assert_eq!(notice.get("to"), Some(&JsonValue::String("lead".into())));
    crate::u_role_research_report::assert_partial_wait_continues(&outcome.wait_first, 2);
    assert!(outcome.wait_second.is_empty(), "{:?}", outcome.wait_second);
}

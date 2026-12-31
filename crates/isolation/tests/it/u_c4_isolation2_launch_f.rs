use crate::common::{
    CallCounter, CredentialCallLog, FakeCredentials, FakeSignin, FakeUpdates, TrackingCredentials,
    deadline, fresh_creds, fresh_engine, install_lease, launch_context, scope,
};

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use wefton_contracts::platform_policy_records::{
    LeaseOperation, LeaseRequest, LeaseResult, LeaseStatus,
};
use wefton_foundation::core_error::{ErrorCode, WeftonError};

#[test]
fn i08_secret_refs_empty_acquire_nothing() {
    let cred = Arc::new(FakeCredentials {
        acquire_calls: Arc::new(Mutex::new(0)),
        save_calls: Arc::new(Mutex::new(0)),
        with_secret_calls: Arc::new(Mutex::new(0)),
    });
    let signin = FakeSignin {
        calls: CallCounter(Arc::new(Mutex::new(0))),
    };
    let got = wefton_isolation::launch::resolve_secret_references(
        &signin,
        cred.as_ref(),
        &launch_context(),
        &[],
    )
    .unwrap();
    assert!(got.is_empty());
    assert_eq!(*cred.acquire_calls.lock().unwrap(), 0);
    assert_eq!(*cred.save_calls.lock().unwrap(), 0);
}

#[test]
fn i08_secret_refs_never_persisted() {
    let calls = Arc::new(Mutex::new(CredentialCallLog::default()));
    let credentials = TrackingCredentials {
        calls: Arc::clone(&calls),
    };
    let signin = FakeSignin {
        calls: CallCounter(Arc::new(Mutex::new(0))),
    };
    let context = launch_context();
    let names = vec!["WEFTON_SAVED_API_00000000000000000000000000000001".to_string()];
    let leases = wefton_isolation::launch::resolve_secret_references(
        &signin,
        &credentials,
        &context,
        &names,
    )
    .unwrap();
    assert_eq!(leases.len(), 1);
    let call_log = calls.lock().unwrap();
    assert_eq!(call_log.acquired, names);
    assert_eq!(call_log.save_calls, 0);
    assert_eq!(call_log.with_secret_calls, 0);
    assert_eq!(call_log.persist_calls, 0);
    assert_eq!(*signin.calls.0.lock().unwrap(), 0);
}

#[test]
fn e_secret_refs_context_valid() {
    let calls = Arc::new(Mutex::new(CredentialCallLog::default()));
    let credentials = TrackingCredentials {
        calls: Arc::clone(&calls),
    };
    let context = launch_context();
    let names = vec!["WEFTON_SAVED_API_00000000000000000000000000000001".to_string()];
    let leases = wefton_isolation::launch::resolve_secret_references(
        &FakeSignin {
            calls: CallCounter(Arc::new(Mutex::new(0))),
        },
        &credentials,
        &context,
        &names,
    )
    .unwrap();
    assert_eq!(leases.len(), 1);
    assert_eq!(leases[0].launch_context(), &context);
    assert_eq!(calls.lock().unwrap().acquired.len(), 1);
}

#[test]
fn i07_launch_lease_forwards_request_and_result() {
    let updates = FakeUpdates {
        calls: CallCounter(Arc::new(Mutex::new(0))),
        last_request: Arc::new(Mutex::new(None)),
        answer: Arc::new(Mutex::new(Ok(LeaseResult {
            interface_revision: "i07".to_string(),
            schema_version: 1,
            request_id: "rid-1".to_string(),
            scope: scope(),
            reason_code: "lease".to_string(),
            status: LeaseStatus::Granted,
            lease: None,
            owner_ref: None,
            operation_ref: None,
        }))),
    };
    let mut lease = install_lease();
    lease.request_id = "rid-1".to_string();
    let request = LeaseRequest {
        interface_revision: "i07".to_string(),
        schema_version: 1,
        request_id: "rid-1".to_string(),
        scope: scope(),
        reason_code: "lease".to_string(),
        operation: LeaseOperation::Acquire,
        lease,
        expected_fencing_revision: 7,
        expected_install_generation: None,
        work_identity_ref: None,
        tree_identity_ref: None,
        deadline: deadline(),
    };
    let got = wefton_isolation::launch::launch_lease(&updates, &request).unwrap();
    assert_eq!(got.status, LeaseStatus::Granted);
    assert_eq!(got.interface_revision, "i07");
    assert_eq!(got.schema_version, 1);
    assert_eq!(got.request_id, "rid-1");
    assert_eq!(got.scope, scope());
    assert_eq!(got.reason_code, "lease");
    assert_eq!(got.lease, None);
    assert_eq!(got.owner_ref, None);
    assert_eq!(got.operation_ref, None);
    assert_eq!(*updates.calls.0.lock().unwrap(), 1);
    let seen = updates.last_request.lock().unwrap().clone().unwrap();
    assert_eq!(seen.request_id, request.request_id);
    assert_eq!(seen.operation, request.operation);
    assert_eq!(
        seen.expected_fencing_revision,
        request.expected_fencing_revision
    );
}

#[test]
fn i07_launch_lease_busy_is_a_result() {
    let updates = FakeUpdates {
        calls: CallCounter(Arc::new(Mutex::new(0))),
        last_request: Arc::new(Mutex::new(None)),
        answer: Arc::new(Mutex::new(Ok(LeaseResult {
            interface_revision: "i07".to_string(),
            schema_version: 1,
            request_id: "rid".to_string(),
            scope: scope(),
            reason_code: "lease".to_string(),
            status: LeaseStatus::Busy,
            lease: None,
            owner_ref: Some("owner".to_string()),
            operation_ref: Some("op".to_string()),
        }))),
    };
    let request = LeaseRequest {
        interface_revision: "i07".to_string(),
        schema_version: 1,
        request_id: "rid".to_string(),
        scope: scope(),
        reason_code: "lease".to_string(),
        operation: LeaseOperation::Acquire,
        lease: {
            let mut l = install_lease();
            l.fencing_revision = 1;
            l
        },
        expected_fencing_revision: 1,
        expected_install_generation: None,
        work_identity_ref: None,
        tree_identity_ref: None,
        deadline: deadline(),
    };
    let got = wefton_isolation::launch::launch_lease(&updates, &request).unwrap();
    assert_eq!(got.status, LeaseStatus::Busy);
}

#[test]
fn i07_launch_lease_error_passes_through() {
    let updates = FakeUpdates {
        calls: CallCounter(Arc::new(Mutex::new(0))),
        last_request: Arc::new(Mutex::new(None)),
        answer: Arc::new(Mutex::new(Err(WeftonError {
            code: ErrorCode::Conflict,
            message: "busy".to_string(),
            details: BTreeMap::new(),
        }))),
    };
    let request = LeaseRequest {
        interface_revision: "i07".to_string(),
        schema_version: 1,
        request_id: "rid".to_string(),
        scope: scope(),
        reason_code: "lease".to_string(),
        operation: LeaseOperation::Acquire,
        lease: {
            let mut l = install_lease();
            l.fencing_revision = 1;
            l
        },
        expected_fencing_revision: 1,
        expected_install_generation: None,
        work_identity_ref: None,
        tree_identity_ref: None,
        deadline: deadline(),
    };
    let err = wefton_isolation::launch::launch_lease(&updates, &request).unwrap_err();
    assert_eq!(err.code, ErrorCode::Conflict);
    assert_eq!(*updates.calls.0.lock().unwrap(), 1);
}

fn remove_with(
    prefix: &str,
    keep: &[String],
    own: Option<&str>,
) -> Result<wefton_isolation::launch::OrphanRemoval, WeftonError> {
    let engine = fresh_engine();
    wefton_isolation::launch::remove_orphans(&engine, prefix, keep, own, &|_| false)
}

#[test]
fn e_remove_orphans_engine_valid() {
    let engine = fresh_engine();
    let err = wefton_isolation::launch::remove_orphans(
        &engine,
        "wefton-agent-0123abcd-",
        &[],
        None,
        &|_| false,
    )
    .err()
    .unwrap();
    assert_eq!(err.code, ErrorCode::Unsupported);
    assert_eq!(err.message, "remove_orphans not available in this build");
    assert_eq!(*engine.probe_calls.0.lock().unwrap(), 0);
    assert_eq!(*engine.spawn_calls.0.lock().unwrap(), 0);
}

#[test]
fn e_remove_orphans_unsupported_prefix_cases() {
    struct Case {
        name: &'static str,
        prefix: &'static str,
    }
    const CASES: &[Case] = &[
        Case {
            name: "e_remove_orphans_valid_prefix_staged",
            prefix: "wefton-agent-0123abcd-",
        },
        Case {
            name: "e_remove_orphans_prefix_hex_8",
            prefix: "wefton-agent-abcdef12-",
        },
        Case {
            name: "e_remove_orphans_keep_empty_list",
            prefix: "wefton-agent-0123abcd-",
        },
        Case {
            name: "e_remove_orphans_own_hash_absent",
            prefix: "wefton-agent-0123abcd-",
        },
    ];
    for case in CASES {
        let err = remove_with(case.prefix, &[], None)
            .err()
            .unwrap_or_else(|| panic!("case {} unexpectedly succeeded", case.name));
        assert_eq!(err.code, ErrorCode::Unsupported, "case {}", case.name);
        assert_eq!(
            err.message, "remove_orphans not available in this build",
            "case {}",
            case.name,
        );
    }
}

#[test]
fn e_remove_orphans_prefix_empty() {
    let err = remove_with("", &[], None).err().unwrap();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(err.message, "prefix must be wefton-agent-<8 hex>-");
}

#[test]
fn e_remove_orphans_prefix_blank() {
    let err = remove_with("   ", &[], None).err().unwrap();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(err.message, "prefix must be wefton-agent-<8 hex>-");
}

#[test]
fn e_remove_orphans_bad_prefix_cases() {
    struct Case {
        name: &'static str,
        prefix: &'static str,
    }
    const CASES: &[Case] = &[
        Case {
            name: "e_remove_orphans_prefix_hex_7",
            prefix: "wefton-agent-abcdef1-",
        },
        Case {
            name: "e_remove_orphans_prefix_hex_9",
            prefix: "wefton-agent-abcdef123-",
        },
        Case {
            name: "e_remove_orphans_prefix_non_ascii",
            prefix: "wefton-agent-abcdéf1-",
        },
    ];
    for case in CASES {
        let err = remove_with(case.prefix, &[], None)
            .err()
            .unwrap_or_else(|| panic!("case {} unexpectedly succeeded", case.name));
        assert_eq!(err.code, ErrorCode::InvalidInput, "case {}", case.name);
        assert_eq!(
            err.message, "prefix must be wefton-agent-<8 hex>-",
            "case {}",
            case.name,
        );
    }
}

#[test]
fn e_remove_orphans_keep_empty_name() {
    let err = remove_with("wefton-agent-0123abcd-", &[String::new()], None)
        .err()
        .unwrap();
    assert_eq!(err.code, ErrorCode::Unsupported);
    assert_eq!(err.message, "remove_orphans not available in this build");
}

#[test]
fn e_remove_orphans_keep_blank_name() {
    let err = remove_with("wefton-agent-0123abcd-", &[" ".to_string()], None)
        .err()
        .unwrap();
    assert_eq!(err.code, ErrorCode::Unsupported);
    assert_eq!(err.message, "remove_orphans not available in this build");
}

#[test]
fn e_remove_orphans_keep_non_ascii() {
    let keep = ["wefton-agent-é0123abc-x".to_string()];
    let err = remove_with("wefton-agent-0123abcd-", &keep, None)
        .err()
        .unwrap();
    assert_eq!(err.code, ErrorCode::Unsupported);
    assert_eq!(err.message, "remove_orphans not available in this build");
}

#[test]
fn e_remove_orphans_keep_duplicates() {
    let dup = "wefton-agent-0123abcd-aaaaaaaa-bbbbbbbb-cccccccc".to_string();
    let err = remove_with("wefton-agent-0123abcd-", &[dup.clone(), dup], None)
        .err()
        .unwrap();
    assert_eq!(err.code, ErrorCode::Unsupported);
    assert_eq!(err.message, "remove_orphans not available in this build");
}

#[test]
fn e_remove_orphans_keep_one_name() {
    let keep = ["wefton-agent-0123abcd-aaaaaaaa-bbbbbbbb-cccccccc".to_string()];
    let err = remove_with("wefton-agent-0123abcd-", &keep, None)
        .err()
        .unwrap();
    assert_eq!(err.code, ErrorCode::Unsupported);
    assert_eq!(err.message, "remove_orphans not available in this build");
}

#[test]
fn e_remove_orphans_own_hash_cases() {
    struct Case {
        name: &'static str,
        own: Option<&'static str>,
    }
    const CASES: &[Case] = &[
        Case {
            name: "e_remove_orphans_own_hash_empty",
            own: Some(""),
        },
        Case {
            name: "e_remove_orphans_own_hash_blank",
            own: Some("   "),
        },
        Case {
            name: "e_remove_orphans_own_hash_zero",
            own: Some("00000000"),
        },
        Case {
            name: "e_remove_orphans_own_hash_non_ascii",
            own: Some("éééé"),
        },
        Case {
            name: "e_remove_orphans_own_hash_valid",
            own: Some("abcd1234"),
        },
    ];
    for case in CASES {
        let err = remove_with("wefton-agent-0123abcd-", &[], case.own)
            .err()
            .unwrap_or_else(|| panic!("case {} unexpectedly succeeded", case.name));
        assert_eq!(err.code, ErrorCode::Unsupported, "case {}", case.name);
        assert_eq!(
            err.message, "remove_orphans not available in this build",
            "case {}",
            case.name,
        );
    }
}

#[test]
fn e_remove_orphans_is_live_none_live() {
    let engine = fresh_engine();
    let err = wefton_isolation::launch::remove_orphans(
        &engine,
        "wefton-agent-0123abcd-",
        &[],
        None,
        &|_| false,
    )
    .err()
    .unwrap();
    assert_eq!(err.code, ErrorCode::Unsupported);
    assert_eq!(err.message, "remove_orphans not available in this build");
}

#[test]
fn e_remove_orphans_is_live_all_live() {
    let engine = fresh_engine();
    let err = wefton_isolation::launch::remove_orphans(
        &engine,
        "wefton-agent-0123abcd-",
        &[],
        None,
        &|_| true,
    )
    .err()
    .unwrap();
    assert_eq!(err.code, ErrorCode::Unsupported);
    assert_eq!(err.message, "remove_orphans not available in this build");
}

#[test]
fn e_secret_refs_signin_not_called() {
    let signin = FakeSignin {
        calls: CallCounter(Arc::new(Mutex::new(0))),
    };
    let creds = fresh_creds();
    let got = wefton_isolation::launch::resolve_secret_references(
        &signin,
        creds.as_ref(),
        &launch_context(),
        &[],
    )
    .unwrap();
    assert!(got.is_empty());
    assert_eq!(*signin.calls.0.lock().unwrap(), 0);
    assert_eq!(*creds.acquire_calls.lock().unwrap(), 0);
}

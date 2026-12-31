use crate::common::{
    CallCounter, FakeAudit, FakeCredentials, FakeEngine, FakeFilesystem, FakeLifecycle, FakePolicy,
    FakeProjects, FakeSignin, FakeState, FakeStore, FakeUpdates, scope,
};

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use wefton_contracts::platform_policy_records::{LeaseResult, LeaseStatus};
use wefton_contracts::platform_records::BackendProbeStatus;
use wefton_execution_ports::isolation_backend::IsolationBackend;
use wefton_feature_ports::isolation::IsolationService;
use wefton_foundation::core_error::ErrorCode;

#[test]
fn i08_coordinator_construction_makes_no_port_call() {
    let engine = Arc::new(FakeEngine {
        probe_calls: CallCounter(Arc::new(Mutex::new(0))),
        spawn_calls: CallCounter(Arc::new(Mutex::new(0))),
        probe_status: Arc::new(Mutex::new(BackendProbeStatus::Supported)),
    });
    let state = Arc::new(FakeState {
        store: FakeStore::new(),
        audit: FakeAudit::new(),
        fs: Arc::new(FakeFilesystem::new(PathBuf::from("/d"))),
        credentials: Arc::new(FakeCredentials {
            acquire_calls: Arc::new(Mutex::new(0)),
            save_calls: Arc::new(Mutex::new(0)),
            with_secret_calls: Arc::new(Mutex::new(0)),
        }),
    });
    let signin = Arc::new(FakeSignin {
        calls: CallCounter(Arc::new(Mutex::new(0))),
    });
    let policy = Arc::new(FakePolicy {
        calls: CallCounter(Arc::new(Mutex::new(0))),
    });
    let projects = Arc::new(FakeProjects {
        calls: CallCounter(Arc::new(Mutex::new(0))),
    });
    let updates = Arc::new(FakeUpdates {
        calls: CallCounter(Arc::new(Mutex::new(0))),
        last_request: Arc::new(Mutex::new(None)),
        answer: Arc::new(Mutex::new(Ok(LeaseResult {
            interface_revision: String::new(),
            schema_version: 0,
            request_id: String::new(),
            scope: scope(),
            reason_code: String::new(),
            status: LeaseStatus::Granted,
            lease: None,
            owner_ref: None,
            operation_ref: None,
        }))),
    });
    let lifecycle = Arc::new(FakeLifecycle {
        calls: CallCounter(Arc::new(Mutex::new(0))),
    });
    let state_c = Arc::clone(&state);
    let engine_c = Arc::clone(&engine);
    let signin_c = Arc::clone(&signin);
    let policy_c = Arc::clone(&policy);
    let projects_c = Arc::clone(&projects);
    let updates_c = Arc::clone(&updates);
    let lifecycle_c = Arc::clone(&lifecycle);
    wefton_isolation::launch::isolation_coordinator(
        engine, state, signin, policy, projects, updates, lifecycle,
    );
    assert_eq!(*state_c.fs.port_calls.lock().unwrap(), 0);
    assert_eq!(*state_c.credentials.acquire_calls.lock().unwrap(), 0);
    assert_eq!(*state_c.credentials.save_calls.lock().unwrap(), 0);
    assert_eq!(*state_c.credentials.with_secret_calls.lock().unwrap(), 0);
    assert_eq!(*engine_c.probe_calls.0.lock().unwrap(), 0);
    assert_eq!(*engine_c.spawn_calls.0.lock().unwrap(), 0);
    assert_eq!(*signin_c.calls.0.lock().unwrap(), 0);
    assert_eq!(*policy_c.calls.0.lock().unwrap(), 0);
    assert_eq!(*projects_c.calls.0.lock().unwrap(), 0);
    assert_eq!(*updates_c.calls.0.lock().unwrap(), 0);
    assert_eq!(*lifecycle_c.calls.0.lock().unwrap(), 0);
}

#[test]
fn e_credential_context_project_cases() {
    struct Case {
        name: &'static str,
        project: &'static str,
    }
    const CASES: &[Case] = &[
        Case {
            name: "e_credential_context_project_blank",
            project: "   ",
        },
        Case {
            name: "e_credential_context_project_non_ascii",
            project: "projé",
        },
        Case {
            name: "e_credential_context_project_valid",
            project: "project-1",
        },
    ];
    for case in CASES {
        let (coord, _) = sample_coordinator(BackendProbeStatus::Supported);
        let err = IsolationService::credential_context(&coord, case.project)
            .err()
            .unwrap_or_else(|| panic!("case {} unexpectedly succeeded", case.name));
        assert_eq!(err.code, ErrorCode::Unsupported, "case {}", case.name);
        assert_eq!(
            err.message, "credential_context not available in this build",
            "case {}",
            case.name,
        );
    }
}

#[test]
fn e_egress_plan_project_cases() {
    struct Case {
        name: &'static str,
        project: &'static str,
    }
    const CASES: &[Case] = &[
        Case {
            name: "e_egress_plan_project_empty",
            project: "",
        },
        Case {
            name: "e_egress_plan_project_blank",
            project: "   ",
        },
        Case {
            name: "e_egress_plan_project_non_ascii",
            project: "projé",
        },
        Case {
            name: "e_egress_plan_project_valid",
            project: "project-1",
        },
    ];
    for case in CASES {
        let (coord, _) = sample_coordinator(BackendProbeStatus::Supported);
        let err = IsolationService::egress_plan(&coord, case.project)
            .err()
            .unwrap_or_else(|| panic!("case {} unexpectedly succeeded", case.name));
        assert_eq!(err.code, ErrorCode::Unsupported, "case {}", case.name);
        assert_eq!(
            err.message, "egress_plan not available in this build",
            "case {}",
            case.name,
        );
    }
}

#[test]
fn e_launch_context_project_cases() {
    struct Case {
        name: &'static str,
        project: &'static str,
    }
    const CASES: &[Case] = &[
        Case {
            name: "e_launch_context_project_empty",
            project: "",
        },
        Case {
            name: "e_launch_context_project_blank",
            project: "   ",
        },
        Case {
            name: "e_launch_context_project_non_ascii",
            project: "projé",
        },
        Case {
            name: "e_launch_context_project_valid",
            project: "project-1",
        },
    ];
    for case in CASES {
        let (coord, _) = sample_coordinator(BackendProbeStatus::Supported);
        let err = IsolationService::launch_context(&coord, case.project)
            .err()
            .unwrap_or_else(|| panic!("case {} unexpectedly succeeded", case.name));
        assert_eq!(err.code, ErrorCode::Unsupported, "case {}", case.name);
        assert_eq!(
            err.message, "launch_context not available in this build",
            "case {}",
            case.name,
        );
    }
}

fn sample_coordinator(
    status: BackendProbeStatus,
) -> (
    wefton_isolation::launch::IsolationCoordinator,
    Arc<FakeEngine>,
) {
    let engine = Arc::new(FakeEngine {
        probe_calls: CallCounter(Arc::new(Mutex::new(0))),
        spawn_calls: CallCounter(Arc::new(Mutex::new(0))),
        probe_status: Arc::new(Mutex::new(status)),
    });
    let backend: Arc<dyn IsolationBackend> = Arc::clone(&engine) as Arc<dyn IsolationBackend>;
    let coord = wefton_isolation::launch::isolation_coordinator(
        backend,
        Arc::new(FakeState {
            store: FakeStore::new(),
            audit: FakeAudit::new(),
            fs: Arc::new(FakeFilesystem::new(PathBuf::from("/d"))),
            credentials: Arc::new(FakeCredentials {
                acquire_calls: Arc::new(Mutex::new(0)),
                save_calls: Arc::new(Mutex::new(0)),
                with_secret_calls: Arc::new(Mutex::new(0)),
            }),
        }),
        Arc::new(FakeSignin {
            calls: CallCounter(Arc::new(Mutex::new(0))),
        }),
        Arc::new(FakePolicy {
            calls: CallCounter(Arc::new(Mutex::new(0))),
        }),
        Arc::new(FakeProjects {
            calls: CallCounter(Arc::new(Mutex::new(0))),
        }),
        Arc::new(FakeUpdates {
            calls: CallCounter(Arc::new(Mutex::new(0))),
            last_request: Arc::new(Mutex::new(None)),
            answer: Arc::new(Mutex::new(Ok(LeaseResult {
                interface_revision: String::new(),
                schema_version: 0,
                request_id: String::new(),
                scope: scope(),
                reason_code: String::new(),
                status: LeaseStatus::Granted,
                lease: None,
                owner_ref: None,
                operation_ref: None,
            }))),
        }),
        Arc::new(FakeLifecycle {
            calls: CallCounter(Arc::new(Mutex::new(0))),
        }),
    );
    (coord, engine)
}

use crate::common::{
    CallCounter, CredentialCallLog, FakeFilesystem, FakeProcess, FakeSignin, FixedClock,
    TrackingCredentials, fresh_creds, host_json, iso, launch_context, port_err, state_over,
};

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_contracts::platform_records::PlatformDeadline;
use wefton_contracts::platform_tree_records::{TreeLivenessRequest, TreeLivenessResult};
use wefton_execution_ports::process::ProcessPort;
use wefton_foundation::core_error::{ErrorCode, WeftonError};

#[test]
fn i08_secret_refs_one_lease_per_name() {
    let calls = Arc::new(Mutex::new(CredentialCallLog::default()));
    let credentials = TrackingCredentials {
        calls: Arc::clone(&calls),
    };
    let signin = FakeSignin {
        calls: CallCounter(Arc::new(Mutex::new(0))),
    };
    let context = launch_context();
    let names = vec![
        "WEFTON_SAVED_API_00000000000000000000000000000001".to_string(),
        "WEFTON_SAVED_API_00000000000000000000000000000002".to_string(),
    ];
    let leases = wefton_isolation::launch::resolve_secret_references(
        &signin,
        &credentials,
        &context,
        &names,
    )
    .unwrap();
    assert_eq!(leases.len(), 2);
    assert_eq!(calls.lock().unwrap().acquired, names);
    for lease in &leases {
        assert_eq!(lease.launch_context(), &context);
    }
    assert_eq!(*signin.calls.0.lock().unwrap(), 0);
}

#[test]
fn e_secret_refs_credentials_valid() {
    let calls = Arc::new(Mutex::new(CredentialCallLog::default()));
    let credentials = TrackingCredentials {
        calls: Arc::clone(&calls),
    };
    let names = vec!["WEFTON_SAVED_API_00000000000000000000000000000001".to_string()];
    let leases = wefton_isolation::launch::resolve_secret_references(
        &FakeSignin {
            calls: CallCounter(Arc::new(Mutex::new(0))),
        },
        &credentials,
        &launch_context(),
        &names,
    )
    .unwrap();
    assert_eq!(leases.len(), 1);
    assert_eq!(calls.lock().unwrap().acquired, names);
}

#[test]
fn e_secret_refs_name_cases() {
    struct Case {
        name: &'static str,
        value: &'static str,
    }
    const CASES: &[Case] = &[
        Case {
            name: "e_secret_refs_name_empty",
            value: "",
        },
        Case {
            name: "e_secret_refs_name_blank",
            value: "   ",
        },
        Case {
            name: "e_secret_refs_name_non_ascii",
            value: "é",
        },
    ];
    for case in CASES {
        let calls = Arc::new(Mutex::new(CredentialCallLog::default()));
        let credentials = TrackingCredentials {
            calls: Arc::clone(&calls),
        };
        let names = vec![case.value.to_string()];
        let err = wefton_isolation::launch::resolve_secret_references(
            &FakeSignin {
                calls: CallCounter(Arc::new(Mutex::new(0))),
            },
            &credentials,
            &launch_context(),
            &names,
        )
        .err()
        .unwrap_or_else(|| panic!("case {} unexpectedly succeeded", case.name));
        assert_eq!(err.code, ErrorCode::InvalidInput, "case {}", case.name);
        assert_eq!(
            err.message, "credential reference is not an opaque stored-key reference",
            "case {}",
            case.name,
        );
        assert!(
            calls.lock().unwrap().acquired.is_empty(),
            "case {}",
            case.name
        );
    }
}

struct RefusingProcess {
    inner: FakeProcess,
}

impl ProcessPort for RefusingProcess {
    fn wait_exit(
        &self,
        tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        deadline: &PlatformDeadline,
    ) -> Result<Option<wefton_execution_ports::process::ChildExit>, WeftonError> {
        self.inner.wait_exit(tree, deadline)
    }

    fn spawn_detached(
        &self,
        request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError> {
        self.inner.spawn_detached(request)
    }

    fn spawn(
        &self,
        request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<wefton_execution_ports::process::ChildHandle, WeftonError> {
        self.inner.spawn(request)
    }

    fn check_fresh_identity(
        &self,
        _request: &TreeLivenessRequest,
    ) -> Result<TreeLivenessResult, WeftonError> {
        Err(port_err())
    }

    fn sample_activity(
        &self,
        tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        self.inner.sample_activity(tree)
    }

    fn close_tree(
        &self,
        request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
        self.inner.close_tree(request)
    }
}

fn live_process() -> FakeProcess {
    FakeProcess {
        alive: Arc::new(Mutex::new(HashMap::from([(42, true)]))),
    }
}

fn fresh_now() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(100)
}

fn base_hb() -> SystemTime {
    UNIX_EPOCH + Duration::from_millis(1_000_000)
}

fn record_with(fs: FakeFilesystem, heartbeat: SystemTime) -> Arc<FakeFilesystem> {
    fs.seed(
        Path::new("sandbox-hosts/abcd1234.json"),
        host_json("abcd1234", 42, &iso(heartbeat)).as_bytes(),
    );
    Arc::new(fs)
}

fn record_at(data_dir: &Path, heartbeat: SystemTime) -> Arc<FakeFilesystem> {
    record_with(FakeFilesystem::new(data_dir.to_path_buf()), heartbeat)
}

#[test]
fn e_start_lease_host_id_cases() {
    struct Case {
        name: &'static str,
        host_id: &'static str,
        want_file: &'static str,
    }
    const CASES: &[Case] = &[
        Case {
            name: "e_start_lease_host_id_blank",
            host_id: "   ",
            want_file: "sandbox-hosts/0aad7da7.json",
        },
        Case {
            name: "e_start_lease_host_id_non_ascii",
            host_id: "摘要",
            want_file: "sandbox-hosts/21c04b2e.json",
        },
    ];
    for case in CASES {
        let data_dir = PathBuf::from("/srv/wefton-data");
        let fs = Arc::new(FakeFilesystem::new(data_dir.clone()));
        let state = state_over(Arc::clone(&fs));
        let lease = wefton_isolation::launch::start_host_lease(
            &state,
            &data_dir,
            case.host_id,
            4242,
            &FixedClock,
        )
        .unwrap_or_else(|err| panic!("case {} unexpectedly failed: {err:?}", case.name));
        assert_eq!(
            lease.path(),
            data_dir.join(case.want_file),
            "case {}",
            case.name
        );
        assert!(fs.has(Path::new(case.want_file)), "case {}", case.name);
    }
}

#[test]
fn e_is_host_live_state_checked_path_refused() {
    let dd = Path::new("/tmp/data");
    let fs = record_with(FakeFilesystem::refusing(dd.to_path_buf()), fresh_now());
    let state = state_over(fs);
    let got = wefton_isolation::launch::is_host_live(
        &state,
        &live_process(),
        dd,
        "abcd1234",
        fresh_now(),
    )
    .unwrap();
    assert!(!got);
}

#[test]
fn e_is_host_live_valid_cases() {
    struct Case {
        name: &'static str,
        dir: &'static str,
    }
    const CASES: &[Case] = &[
        Case {
            name: "e_is_host_live_state_valid",
            dir: "/tmp/data",
        },
        Case {
            name: "e_is_host_live_process_valid",
            dir: "/tmp/data",
        },
        Case {
            name: "e_is_host_live_data_dir_valid",
            dir: "/tmp/other",
        },
        Case {
            name: "e_is_host_live_hash_len_8",
            dir: "/tmp/data",
        },
    ];
    for case in CASES {
        let dd = Path::new(case.dir);
        let state = state_over(record_at(dd, fresh_now()));
        let got = wefton_isolation::launch::is_host_live(
            &state,
            &live_process(),
            dd,
            "abcd1234",
            fresh_now(),
        )
        .unwrap_or_else(|err| panic!("case {} unexpectedly failed: {err:?}", case.name));
        assert!(got, "case {}", case.name);
    }
}

#[test]
fn e_is_host_live_process_refused() {
    let dd = Path::new("/tmp/data");
    let state = state_over(record_at(dd, fresh_now()));
    let process = RefusingProcess {
        inner: live_process(),
    };
    let got = wefton_isolation::launch::is_host_live(&state, &process, dd, "abcd1234", fresh_now())
        .unwrap();
    assert!(!got);
}

#[test]
fn e_is_host_live_data_dir_cases() {
    struct Case {
        name: &'static str,
        dir: &'static str,
    }
    const CASES: &[Case] = &[
        Case {
            name: "e_is_host_live_data_dir_empty",
            dir: "",
        },
        Case {
            name: "e_is_host_live_data_dir_blank",
            dir: "   ",
        },
        Case {
            name: "e_is_host_live_data_dir_non_ascii",
            dir: "/tmp/données",
        },
        Case {
            name: "e_is_host_live_data_dir_absent",
            dir: "/tmp/absent",
        },
    ];
    for case in CASES {
        let state = state_over(record_at(Path::new("/tmp/data"), fresh_now()));
        let got = wefton_isolation::launch::is_host_live(
            &state,
            &live_process(),
            Path::new(case.dir),
            "abcd1234",
            fresh_now(),
        )
        .unwrap_or_else(|err| panic!("case {} unexpectedly failed: {err:?}", case.name));
        assert!(!got, "case {}", case.name);
    }
}

#[test]
fn e_is_host_live_hash_empty() {
    let dd = Path::new("/tmp/data");
    let state = state_over(record_at(dd, fresh_now()));
    let got = wefton_isolation::launch::is_host_live(&state, &live_process(), dd, "", fresh_now())
        .unwrap();
    assert!(!got);
}

#[test]
fn e_is_host_live_hash_blank() {
    let dd = Path::new("/tmp/data");
    let state = state_over(record_at(dd, fresh_now()));
    let got =
        wefton_isolation::launch::is_host_live(&state, &live_process(), dd, "   ", fresh_now())
            .unwrap();
    assert!(!got);
}

#[test]
fn e_is_host_live_hash_len_7() {
    let dd = Path::new("/tmp/data");
    let fs = record_at(dd, fresh_now());
    fs.seed(
        Path::new("sandbox-hosts/abcd123.json"),
        host_json("abcd123", 42, &iso(fresh_now())).as_bytes(),
    );
    let state = state_over(fs);
    let got =
        wefton_isolation::launch::is_host_live(&state, &live_process(), dd, "abcd123", fresh_now())
            .unwrap();
    assert!(!got);
}

#[test]
fn e_is_host_live_hash_len_9() {
    let dd = Path::new("/tmp/data");
    let fs = record_at(dd, fresh_now());
    fs.seed(
        Path::new("sandbox-hosts/abcd12345.json"),
        host_json("abcd12345", 42, &iso(fresh_now())).as_bytes(),
    );
    let state = state_over(fs);
    let got = wefton_isolation::launch::is_host_live(
        &state,
        &live_process(),
        dd,
        "abcd12345",
        fresh_now(),
    )
    .unwrap();
    assert!(!got);
}

#[test]
fn e_is_host_live_hash_non_ascii() {
    let dd = Path::new("/tmp/data");
    let fs = record_at(dd, fresh_now());
    fs.seed(
        Path::new("sandbox-hosts/ébcdef1.json"),
        host_json("ébcdef1", 42, &iso(fresh_now())).as_bytes(),
    );
    let state = state_over(fs);
    let got =
        wefton_isolation::launch::is_host_live(&state, &live_process(), dd, "ébcdef1", fresh_now())
            .unwrap();
    assert!(!got);
}

#[test]
fn e_is_host_live_now_epoch_zero() {
    let dd = Path::new("/tmp/data");
    let state = state_over(record_at(dd, fresh_now()));
    let got =
        wefton_isolation::launch::is_host_live(&state, &live_process(), dd, "abcd1234", UNIX_EPOCH)
            .unwrap();
    assert!(got);
}

#[test]
fn e_is_host_live_age_29999() {
    let dd = Path::new("/tmp/data");
    let state = state_over(record_at(dd, base_hb()));
    let now = base_hb() + Duration::from_millis(29_999);
    let got = wefton_isolation::launch::is_host_live(&state, &live_process(), dd, "abcd1234", now)
        .unwrap();
    assert!(got);
}

#[test]
fn e_is_host_live_age_30001() {
    let dd = Path::new("/tmp/data");
    let state = state_over(record_at(dd, base_hb()));
    let now = base_hb() + Duration::from_millis(30_001);
    let got = wefton_isolation::launch::is_host_live(&state, &live_process(), dd, "abcd1234", now)
        .unwrap();
    assert!(!got);
}

#[test]
fn e_is_host_live_now_equals_heartbeat() {
    let dd = Path::new("/tmp/data");
    let state = state_over(record_at(dd, UNIX_EPOCH));
    let got =
        wefton_isolation::launch::is_host_live(&state, &live_process(), dd, "abcd1234", UNIX_EPOCH)
            .unwrap();
    assert!(got);
}

#[test]
fn e_secret_refs_signin_refusing() {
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
}

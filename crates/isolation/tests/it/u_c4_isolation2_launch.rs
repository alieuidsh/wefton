use crate::common::{
    CallCounter, CredentialCallLog, FakeAudit, FakeCredentials, FakeEngine, FakeFilesystem,
    FakeProcess, FakeSignin, FakeState, FakeStore, FixedClock, TrackingCredentials, host_json, iso,
    launch_context,
};

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_contracts::platform_records::BackendProbeStatus;
use wefton_foundation::core_error::ErrorCode;
use wefton_isolation::launch::HostLease;

#[test]
fn i14_host_heartbeat_ms_is_5000() {
    assert_eq!(wefton_isolation::launch::host_heartbeat_ms(), 5_000);
}

#[test]
fn i14_host_stale_ms_is_30000() {
    assert_eq!(wefton_isolation::launch::host_stale_ms(), 30_000);
}

#[test]
fn i14_is_host_live_fresh_record() {
    let data_dir = PathBuf::from("/tmp/data");
    let fs = Arc::new(FakeFilesystem::new(data_dir.clone()));
    fs.seed(
        Path::new("sandbox-hosts/abcd1234.json"),
        host_json("abcd1234", 42, &iso(UNIX_EPOCH + Duration::from_secs(100))).as_bytes(),
    );
    let state = FakeState {
        store: FakeStore::new(),
        audit: FakeAudit::new(),
        fs: Arc::clone(&fs),
        credentials: Arc::new(FakeCredentials {
            acquire_calls: Arc::new(Mutex::new(0)),
            save_calls: Arc::new(Mutex::new(0)),
            with_secret_calls: Arc::new(Mutex::new(0)),
        }),
    };
    let alive = Arc::new(Mutex::new(HashMap::from([(42, true)])));
    let process = FakeProcess { alive };
    let now = UNIX_EPOCH + Duration::from_secs(100);
    let live = wefton_isolation::launch::is_host_live(&state, &process, &data_dir, "abcd1234", now)
        .unwrap();
    assert!(live);
}

#[test]
fn i14_is_host_live_dead_pid() {
    let data_dir = PathBuf::from("/tmp/data");
    let fs = Arc::new(FakeFilesystem::new(data_dir.clone()));
    fs.seed(
        Path::new("sandbox-hosts/abcd1234.json"),
        host_json("abcd1234", 42, &iso(UNIX_EPOCH + Duration::from_secs(100))).as_bytes(),
    );
    let state = FakeState {
        store: FakeStore::new(),
        audit: FakeAudit::new(),
        fs,
        credentials: Arc::new(FakeCredentials {
            acquire_calls: Arc::new(Mutex::new(0)),
            save_calls: Arc::new(Mutex::new(0)),
            with_secret_calls: Arc::new(Mutex::new(0)),
        }),
    };
    let process = FakeProcess {
        alive: Arc::new(Mutex::new(HashMap::new())),
    };
    let now = UNIX_EPOCH + Duration::from_secs(100);
    let live = wefton_isolation::launch::is_host_live(&state, &process, &data_dir, "abcd1234", now)
        .unwrap();
    assert!(!live);
}

#[test]
fn i14_is_host_live_stale_heartbeat() {
    let data_dir = PathBuf::from("/tmp/data");
    let fs = Arc::new(FakeFilesystem::new(data_dir.clone()));
    let hb = UNIX_EPOCH + Duration::from_millis(0);
    fs.seed(
        Path::new("sandbox-hosts/abcd1234.json"),
        host_json("abcd1234", 42, &iso(hb)).as_bytes(),
    );
    let state = FakeState {
        store: FakeStore::new(),
        audit: FakeAudit::new(),
        fs,
        credentials: Arc::new(FakeCredentials {
            acquire_calls: Arc::new(Mutex::new(0)),
            save_calls: Arc::new(Mutex::new(0)),
            with_secret_calls: Arc::new(Mutex::new(0)),
        }),
    };
    let process = FakeProcess {
        alive: Arc::new(Mutex::new(HashMap::from([(42, true)]))),
    };
    let now = UNIX_EPOCH + Duration::from_millis(90_000);
    let live = wefton_isolation::launch::is_host_live(&state, &process, &data_dir, "abcd1234", now)
        .unwrap();
    assert!(!live);
}

#[test]
fn i14_is_host_live_stale_boundary() {
    let data_dir = PathBuf::from("/tmp/data");
    let fs = Arc::new(FakeFilesystem::new(data_dir.clone()));
    let base = UNIX_EPOCH + Duration::from_millis(1_000_000);
    fs.seed(
        Path::new("sandbox-hosts/abcd1234.json"),
        host_json("abcd1234", 42, &iso(base)).as_bytes(),
    );
    let state = FakeState {
        store: FakeStore::new(),
        audit: FakeAudit::new(),
        fs: Arc::clone(&fs),
        credentials: Arc::new(FakeCredentials {
            acquire_calls: Arc::new(Mutex::new(0)),
            save_calls: Arc::new(Mutex::new(0)),
            with_secret_calls: Arc::new(Mutex::new(0)),
        }),
    };
    let process = FakeProcess {
        alive: Arc::new(Mutex::new(HashMap::from([(42, true)]))),
    };
    let at_bound = base + Duration::from_millis(30_000);
    let over = base + Duration::from_millis(30_001);
    assert!(
        wefton_isolation::launch::is_host_live(&state, &process, &data_dir, "abcd1234", at_bound)
            .unwrap()
    );
    assert!(
        !wefton_isolation::launch::is_host_live(&state, &process, &data_dir, "abcd1234", over)
            .unwrap()
    );
}

#[test]
fn i14_is_host_live_missing_record() {
    let data_dir = PathBuf::from("/tmp/data");
    let fs = Arc::new(FakeFilesystem::new(data_dir.clone()));
    let state = FakeState {
        store: FakeStore::new(),
        audit: FakeAudit::new(),
        fs,
        credentials: Arc::new(FakeCredentials {
            acquire_calls: Arc::new(Mutex::new(0)),
            save_calls: Arc::new(Mutex::new(0)),
            with_secret_calls: Arc::new(Mutex::new(0)),
        }),
    };
    let process = FakeProcess {
        alive: Arc::new(Mutex::new(HashMap::new())),
    };
    assert!(
        !wefton_isolation::launch::is_host_live(
            &state, &process, &data_dir, "abcd1234", UNIX_EPOCH
        )
        .unwrap()
    );
}

#[test]
fn i14_is_host_live_unreadable_record() {
    let data_dir = PathBuf::from("/tmp/data");
    let fs = Arc::new(FakeFilesystem::new(data_dir.clone()));
    fs.seed(
        Path::new("sandbox-hosts/bad00001.json"),
        br#"not json"#.to_vec().as_slice(),
    );
    fs.seed(
        Path::new("sandbox-hosts/bad00002.json"),
        br#"{"pid":"x","heartbeatAt":"t"}"#.to_vec().as_slice(),
    );
    fs.seed(
        Path::new("sandbox-hosts/bad00003.json"),
        br#"{"pid":1,"heartbeatAt":9}"#.to_vec().as_slice(),
    );
    fs.seed(
        Path::new("sandbox-hosts/bad00004.json"),
        br#"{"pid":"1","heartbeatAt":"1970-01-01T00:00:00.000Z"}"#,
    );
    fs.seed(
        Path::new("sandbox-hosts/bad00005.json"),
        br#"{"pid":1,"heartbeatAt":"1970-01-01T00:00:00.000Z",}"#,
    );
    fs.seed(
        Path::new("sandbox-hosts/BAD1234.json"),
        host_json("BAD1234", 1, &iso(UNIX_EPOCH)).as_bytes(),
    );
    let state = FakeState {
        store: FakeStore::new(),
        audit: FakeAudit::new(),
        fs,
        credentials: Arc::new(FakeCredentials {
            acquire_calls: Arc::new(Mutex::new(0)),
            save_calls: Arc::new(Mutex::new(0)),
            with_secret_calls: Arc::new(Mutex::new(0)),
        }),
    };
    let process = FakeProcess {
        alive: Arc::new(Mutex::new(HashMap::from([(1, true)]))),
    };
    for hash in ["bad00001", "bad00002", "bad00003", "bad00004", "bad00005"] {
        let lower = hash.to_ascii_lowercase();
        assert!(
            !wefton_isolation::launch::is_host_live(
                &state, &process, &data_dir, &lower, UNIX_EPOCH
            )
            .unwrap(),
            "hash {lower}"
        );
    }
    assert!(
        !wefton_isolation::launch::is_host_live(&state, &process, &data_dir, "BAD1234", UNIX_EPOCH)
            .unwrap(),
        "hash BAD1234"
    );
}
#[test]
fn start_lease_missing_identity_has_lease_error() {
    let data_dir = PathBuf::from("/srv/wefton-data");
    let mut fs = FakeFilesystem::new(data_dir.clone());
    fs.missing_identity = true;
    let state = FakeState {
        store: FakeStore::new(),
        audit: FakeAudit::new(),
        fs: Arc::new(fs),
        credentials: Arc::new(FakeCredentials {
            acquire_calls: Arc::new(Mutex::new(0)),
            save_calls: Arc::new(Mutex::new(0)),
            with_secret_calls: Arc::new(Mutex::new(0)),
        }),
    };
    let result =
        wefton_isolation::launch::start_host_lease(&state, &data_dir, "host", 1, &FixedClock);
    let err = match result {
        Err(err) => err,
        Ok(_) => panic!("missing identity was accepted"),
    };
    assert_eq!(err.code, ErrorCode::NotFound);
    assert_eq!(err.message, "lease directory identity unavailable");
}

#[test]
fn i14_start_lease_writes_record() {
    let data_dir = PathBuf::from("/srv/wefton-data");
    let fs = Arc::new(FakeFilesystem::new(data_dir.clone()));
    let state = FakeState {
        store: FakeStore::new(),
        audit: FakeAudit::new(),
        fs: Arc::clone(&fs),
        credentials: Arc::new(FakeCredentials {
            acquire_calls: Arc::new(Mutex::new(0)),
            save_calls: Arc::new(Mutex::new(0)),
            with_secret_calls: Arc::new(Mutex::new(0)),
        }),
    };
    let lease = wefton_isolation::launch::start_host_lease(
        &state,
        &data_dir,
        "host-lease",
        4242,
        &FixedClock,
    )
    .unwrap();
    let expected = data_dir.join("sandbox-hosts/adcd58d7.json");
    let record_path = fs.root.join("sandbox-hosts/adcd58d7.json");
    assert_eq!(lease.path(), expected);
    assert_eq!(record_path, lease.path());
    assert!(fs.has(Path::new("sandbox-hosts/adcd58d7.json")));
    let record =
        String::from_utf8(fs.store.lock().unwrap().get(&record_path).cloned().unwrap()).unwrap();
    assert_eq!(host_record_field(&record, "hostHash"), "adcd58d7");
    assert!(record.contains("\"pid\":4242,"));
    assert_eq!(
        host_record_field(&record, "startedAt"),
        "2025-01-02T03:04:05.006Z"
    );
    assert_eq!(
        host_record_field(&record, "heartbeatAt"),
        "2025-01-02T03:04:05.006Z"
    );
    let process = FakeProcess {
        alive: Arc::new(Mutex::new(HashMap::from([(4242, true)]))),
    };
    assert!(
        wefton_isolation::launch::is_host_live(
            &state,
            &process,
            &data_dir,
            "adcd58d7",
            UNIX_EPOCH + Duration::from_millis(1_735_787_045_006)
        )
        .unwrap()
    );
}

fn heartbeat_record_at(now: SystemTime) -> (String, String) {
    let data_dir = PathBuf::from("/srv/wefton-data");
    let fs = Arc::new(FakeFilesystem::new(data_dir.clone()));
    let state = FakeState {
        store: FakeStore::new(),
        audit: FakeAudit::new(),
        fs: Arc::clone(&fs),
        credentials: Arc::new(FakeCredentials {
            acquire_calls: Arc::new(Mutex::new(0)),
            save_calls: Arc::new(Mutex::new(0)),
            with_secret_calls: Arc::new(Mutex::new(0)),
        }),
    };
    let mut lease = wefton_isolation::launch::start_host_lease(
        &state,
        &data_dir,
        "host-lease",
        4242,
        &FixedClock,
    )
    .unwrap();
    let record_path = fs.root.join("sandbox-hosts/adcd58d7.json");
    let before =
        String::from_utf8(fs.store.lock().unwrap().get(&record_path).cloned().unwrap()).unwrap();
    lease.heartbeat(now).unwrap();
    let after =
        String::from_utf8(fs.store.lock().unwrap().get(&record_path).cloned().unwrap()).unwrap();
    (before, after)
}

fn host_record_field<'a>(record: &'a str, field: &str) -> &'a str {
    record
        .split_once(&format!("\"{field}\":\""))
        .unwrap()
        .1
        .split_once('"')
        .unwrap()
        .0
}

#[test]
fn e_host_lease_heartbeat_epoch_zero() {
    let (before, after) = heartbeat_record_at(UNIX_EPOCH);
    assert_eq!(
        host_record_field(&after, "heartbeatAt"),
        "1970-01-01T00:00:00.000Z"
    );
    assert_eq!(
        host_record_field(&before, "startedAt"),
        host_record_field(&after, "startedAt")
    );
}

#[test]
fn e_host_lease_heartbeat_refreshes_record() {
    let (before, after) =
        heartbeat_record_at(UNIX_EPOCH + Duration::from_millis(1_735_787_045_006));
    assert_eq!(
        host_record_field(&after, "heartbeatAt"),
        "2025-01-02T03:04:05.006Z"
    );
    assert_eq!(
        host_record_field(&before, "startedAt"),
        host_record_field(&after, "startedAt")
    );
    assert_eq!(host_record_field(&after, "hostHash"), "adcd58d7");
    assert!(after.contains("\"pid\":4242,"));
}

#[test]
fn i14_lease_release_removes_record() {
    let data_dir = PathBuf::from("/srv/wefton-data");
    let fs = Arc::new(FakeFilesystem::new(data_dir.clone()));
    let state = FakeState {
        store: FakeStore::new(),
        audit: FakeAudit::new(),
        fs: Arc::clone(&fs),
        credentials: Arc::new(FakeCredentials {
            acquire_calls: Arc::new(Mutex::new(0)),
            save_calls: Arc::new(Mutex::new(0)),
            with_secret_calls: Arc::new(Mutex::new(0)),
        }),
    };
    let lease = wefton_isolation::launch::start_host_lease(
        &state,
        &data_dir,
        "host-lease",
        4242,
        &FixedClock,
    )
    .unwrap();
    assert!(fs.has(Path::new("sandbox-hosts/adcd58d7.json")));
    assert_eq!(HostLease::release(lease), Ok(()));
    assert!(!fs.has(Path::new("sandbox-hosts/adcd58d7.json")));
    let process = FakeProcess {
        alive: Arc::new(Mutex::new(HashMap::from([(4242, true)]))),
    };
    assert!(
        !wefton_isolation::launch::is_host_live(
            &state,
            &process,
            &data_dir,
            "adcd58d7",
            UNIX_EPOCH + Duration::from_millis(1_735_787_045_006)
        )
        .unwrap()
    );
}

#[test]
fn i14_orphans_bad_prefix_refused() {
    let engine = FakeEngine {
        probe_calls: CallCounter(Arc::new(Mutex::new(0))),
        spawn_calls: CallCounter(Arc::new(Mutex::new(0))),
        probe_status: Arc::new(Mutex::new(BackendProbeStatus::Supported)),
    };
    let err =
        wefton_isolation::launch::remove_orphans(&engine, "wefton-verify-", &[], None, &|_| false)
            .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(err.message.contains("wefton-agent-<8 hex>-"));
    assert_eq!(*engine.probe_calls.0.lock().unwrap(), 0);
    assert_eq!(*engine.spawn_calls.0.lock().unwrap(), 0);
}

#[test]
fn e_secret_refs_duplicate_names() {
    let calls = Arc::new(Mutex::new(CredentialCallLog::default()));
    let credentials = TrackingCredentials {
        calls: Arc::clone(&calls),
    };
    let name = "WEFTON_SAVED_API_00000000000000000000000000000001".to_string();
    let names = vec![name.clone(), name];
    let leases = wefton_isolation::launch::resolve_secret_references(
        &FakeSignin {
            calls: CallCounter(Arc::new(Mutex::new(0))),
        },
        &credentials,
        &launch_context(),
        &names,
    )
    .unwrap();
    assert_eq!(leases.len(), 2);
    assert_eq!(calls.lock().unwrap().acquired, names);
}

#[test]
fn e_start_lease_zero_pid() {
    let data_dir = PathBuf::from("/srv/wefton-data");
    let fs = Arc::new(FakeFilesystem::new(data_dir.clone()));
    let state = FakeState {
        store: FakeStore::new(),
        audit: FakeAudit::new(),
        fs: Arc::clone(&fs),
        credentials: Arc::new(FakeCredentials {
            acquire_calls: Arc::new(Mutex::new(0)),
            save_calls: Arc::new(Mutex::new(0)),
            with_secret_calls: Arc::new(Mutex::new(0)),
        }),
    };
    let lease =
        wefton_isolation::launch::start_host_lease(&state, &data_dir, "host-lease", 0, &FixedClock)
            .unwrap();
    let bytes = fs
        .store
        .lock()
        .unwrap()
        .get(&lease.path())
        .cloned()
        .unwrap();
    let record = String::from_utf8(bytes).unwrap();
    assert!(record.contains("\"pid\":0,"));
}

#[test]
fn edge_start_lease_records_given_pid() {
    let data_dir = PathBuf::from("/srv/wefton-data");
    let fs = Arc::new(FakeFilesystem::new(data_dir.clone()));
    let state = FakeState {
        store: FakeStore::new(),
        audit: FakeAudit::new(),
        fs: Arc::clone(&fs),
        credentials: Arc::new(FakeCredentials {
            acquire_calls: Arc::new(Mutex::new(0)),
            save_calls: Arc::new(Mutex::new(0)),
            with_secret_calls: Arc::new(Mutex::new(0)),
        }),
    };
    let lease = wefton_isolation::launch::start_host_lease(
        &state,
        &data_dir,
        "host-lease",
        4242,
        &FixedClock,
    )
    .unwrap();
    let record = String::from_utf8(
        fs.store
            .lock()
            .unwrap()
            .get(&lease.path())
            .cloned()
            .unwrap(),
    )
    .unwrap();
    assert!(record.contains("\"pid\":4242,"));
}

#[test]
fn edge_start_lease_times_from_clock() {
    let data_dir = PathBuf::from("/srv/wefton-data");
    let fs = Arc::new(FakeFilesystem::new(data_dir.clone()));
    let state = FakeState {
        store: FakeStore::new(),
        audit: FakeAudit::new(),
        fs: Arc::clone(&fs),
        credentials: Arc::new(FakeCredentials {
            acquire_calls: Arc::new(Mutex::new(0)),
            save_calls: Arc::new(Mutex::new(0)),
            with_secret_calls: Arc::new(Mutex::new(0)),
        }),
    };
    let lease = wefton_isolation::launch::start_host_lease(
        &state,
        &data_dir,
        "host-lease",
        4242,
        &FixedClock,
    )
    .unwrap();
    let record = String::from_utf8(
        fs.store
            .lock()
            .unwrap()
            .get(&lease.path())
            .cloned()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        host_record_field(&record, "startedAt"),
        "2025-01-02T03:04:05.006Z"
    );
    assert_eq!(
        host_record_field(&record, "heartbeatAt"),
        "2025-01-02T03:04:05.006Z"
    );
}

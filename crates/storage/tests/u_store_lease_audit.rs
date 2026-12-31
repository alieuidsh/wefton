use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use wefton_state_ports::store::object_lease::{
    ObjectLeaseConfig, ObjectLeasePort, ObjectLiveness, OwnerIdentityProbe, OwnerLiveness,
    live_reason_lock_held,
};
use wefton_storage::st_store::object_lease::{
    ObjectLeaseService, StaleLeaseRetire, open_object_lease_service,
};

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("wefton lease 租賃-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create scratch directory");
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct ChildGuard(std::process::Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct TestProbe;

impl OwnerIdentityProbe for TestProbe {
    fn current(&self) -> (u32, Option<SystemTime>) {
        let pid = std::process::id();
        (
            pid,
            wefton_process::process_identity::query_process_start_time(pid),
        )
    }

    fn probe(&self, pid: u32, started_at: Option<SystemTime>) -> OwnerLiveness {
        match wefton_process::process_identity::process_identity_status(
            &wefton_process::process_identity::ProcessIdentityQuery {
                pid,
                process_started_at: started_at,
                fresh: false,
            },
        ) {
            wefton_process::process_identity::ProcessIdentityStatus::Match
            | wefton_process::process_identity::ProcessIdentityStatus::Possible => {
                OwnerLiveness::Alive
            }
            wefton_process::process_identity::ProcessIdentityStatus::Dead => OwnerLiveness::Dead,
            wefton_process::process_identity::ProcessIdentityStatus::Mismatch => {
                OwnerLiveness::Mismatch
            }
            wefton_process::process_identity::ProcessIdentityStatus::Unconfirmed => {
                OwnerLiveness::Unconfirmed
            }
        }
    }
}

fn service_for(dir: &Path, ttl_ms: u64) -> ObjectLeaseService {
    open_object_lease_service(
        dir.to_path_buf(),
        ObjectLeaseConfig {
            ttl: Duration::from_millis(ttl_ms),
            lock_timeout: Duration::from_secs(10),
        },
        Arc::new(wefton_process::clock::NativeClock),
        Arc::new(TestProbe),
    )
}

fn record_path_for(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.lease"))
}

fn lock_path_for(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.lease.lock"))
}

fn stale_record_json(pid: u32) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({
        "version": 1,
        "pid": pid,
        "process_started_at_ms": serde_json::Value::Null,
        "heartbeat_ms": 1,
        "ttl_ms": 1_000,
        "nonce": "stale-staged-record",
    }))
    .expect("encode staged record")
}

fn wait_for_file(path: &Path, what: &str) {
    let started = std::time::Instant::now();
    while !path.is_file() {
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "timed out waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn live_reason(liveness: &ObjectLiveness) -> &str {
    match liveness {
        ObjectLiveness::Live { reason } => reason,
        ObjectLiveness::Dead => panic!("expected Live, got Dead"),
        ObjectLiveness::Unknown { reason } => panic!("expected Live, got Unknown({reason})"),
    }
}

#[test]
fn lease_audit_lock_probe_held_lock_keeps_record() {
    if std::env::var("WEFTON_STORE_LEASE_AUDIT_CHILD")
        .ok()
        .as_deref()
        == Some("take-and-wait")
    {
        let dir = PathBuf::from(std::env::var("WEFTON_STORE_LEASE_DIR").expect("child dir"));
        let service = service_for(&dir, 60_000);
        let _guard = service.take("audit-probe-obj").expect("child takes lease");
        std::fs::write(dir.join("held-audit-probe-obj"), b"held").expect("signal held");
        loop {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    let scratch = Scratch::new("audit-probe");
    let service = service_for(&scratch.0, 60_000);
    let mut child = ChildGuard(
        std::process::Command::new(std::env::current_exe().expect("test executable"))
            .args([
                "--exact",
                "lease_audit_lock_probe_held_lock_keeps_record",
                "--nocapture",
            ])
            .env("WEFTON_STORE_LEASE_AUDIT_CHILD", "take-and-wait")
            .env("WEFTON_STORE_LEASE_DIR", &scratch.0)
            .spawn()
            .expect("start child"),
    );
    wait_for_file(&scratch.0.join("held-audit-probe-obj"), "child lease hold");
    let record = record_path_for(&scratch.0, "audit-probe-obj");
    std::fs::write(&record, stale_record_json(4_000_000_000)).expect("stage stale record");
    let staged = std::fs::read(&record).expect("read staged record");
    let liveness = service.liveness("audit-probe-obj");
    assert_eq!(live_reason(&liveness), live_reason_lock_held());
    let outcome = service
        .retire_stale_lease_record("audit-probe-obj")
        .expect("reap held record");
    assert_eq!(
        outcome,
        StaleLeaseRetire::Skipped {
            reason: "lock_held".to_string()
        }
    );
    assert_eq!(
        std::fs::read(&record).expect("held record kept"),
        staged,
        "a held lock must keep the record byte-identical"
    );
    child.0.kill().expect("kill child");
    child.0.wait().expect("wait for child");
}

#[test]
fn lease_audit_heartbeat_different_nonce_keeps_record() {
    use wefton_foundation::core_error::JsonValue;
    let scratch = Scratch::new("audit-heartbeat");
    let service = service_for(&scratch.0, 60_000);
    let guard = service.take("audit-hb-obj").expect("take lease");
    let record = record_path_for(&scratch.0, "audit-hb-obj");
    let taken: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&record).expect("read taken record"))
            .expect("taken record parses");
    let mut other = taken.clone();
    other["nonce"] = serde_json::Value::String("audit-other-writer-nonce".to_string());
    std::fs::write(
        &record,
        serde_json::to_vec(&other).expect("encode other record"),
    )
    .expect("stage other record");
    let staged = std::fs::read(&record).expect("read staged record");
    let refused = match guard.heartbeat() {
        Err(error) => error,
        Ok(()) => panic!("heartbeat with a different owner nonce must be refused"),
    };
    assert_eq!(
        refused.details.get("reason"),
        Some(&JsonValue::String("lease_superseded".to_string()))
    );
    assert_eq!(
        std::fs::read(&record).expect("other record kept"),
        staged,
        "a refused heartbeat must keep the other record byte-identical"
    );
    drop(guard);
}

#[test]
fn lease_audit_reaper_remove_failure_keeps_record() {
    use wefton_foundation::core_error::JsonValue;
    let scratch = Scratch::new("audit-reap-remove");
    let service = service_for(&scratch.0, 60_000);
    let record = record_path_for(&scratch.0, "audit-reap-obj");
    std::fs::write(&record, stale_record_json(4_000_000_000)).expect("stage dead record");
    std::fs::write(lock_path_for(&scratch.0, "audit-reap-obj"), b"").expect("stage lock file");
    let staged = std::fs::read(&record).expect("read staged record");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&scratch.0, std::fs::Permissions::from_mode(0o555))
            .expect("make lease directory undeletable");
    }
    let _held_record = {
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt as _;
            const FILE_SHARE_READ: u32 = 0x0000_0001;
            const FILE_SHARE_WRITE: u32 = 0x0000_0002;
            Some(
                std::fs::OpenOptions::new()
                    .read(true)
                    .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                    .open(&record)
                    .expect("hold record without delete sharing"),
            )
        }
        #[cfg(not(windows))]
        {
            Option::<std::fs::File>::None
        }
    };
    let outcome = service.retire_stale_lease_record("audit-reap-obj");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&scratch.0, std::fs::Permissions::from_mode(0o755))
            .expect("restore lease directory");
    }
    drop(_held_record);
    let failed = match outcome {
        Err(error) => error,
        Ok(outcome) => panic!("reaper with a failing remove must fail, got {outcome:?}"),
    };
    assert_eq!(
        failed.details.get("reason"),
        Some(&JsonValue::String("lease_retire_failed".to_string()))
    );
    assert_eq!(
        std::fs::read(&record).expect("record kept after failed removal"),
        staged,
        "a failed removal must keep the record byte-identical"
    );
}

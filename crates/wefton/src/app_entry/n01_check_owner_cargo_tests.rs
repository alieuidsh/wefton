use super::n01_check_owner::CheckOwner;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_isolation_backends::linux_bubblewrap::{
    CheckOwnershipPort, OwnedCheckLaunch, PreparedCheckLaunch,
};
use wefton_state_ports::store::StatePorts;

type R<T> = Result<T, WeftonError>;

struct FixtureStore;

impl wefton_state_ports::store::StorePort for FixtureStore {
    fn get(&self, _: &str, _: &str) -> R<Option<wefton_state_ports::store::StoredRecord>> {
        Ok(Some(wefton_state_ports::store::StoredRecord {
            id: "task".into(),
            version: 1,
            fields: [
                ("projectId".into(), JsonValue::String("p".into())),
                ("assignee".into(), JsonValue::String("a".into())),
            ]
            .into(),
        }))
    }
    fn list(
        &self,
        _: &str,
        _: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
    ) -> R<Vec<wefton_state_ports::store::StoredRecord>> {
        Ok(Vec::new())
    }
    fn insert(
        &self,
        _: &str,
        row: &wefton_state_ports::store::InsertRecord,
    ) -> R<wefton_state_ports::store::DurableCommit<wefton_state_ports::store::StoredRecord>> {
        Ok(wefton_state_ports::store::DurableCommit {
            value: wefton_state_ports::store::StoredRecord {
                id: row.id.clone(),
                version: 1,
                fields: row.fields.clone(),
            },
        })
    }
    fn update(
        &self,
        _: &str,
        id: &str,
        _: Option<u64>,
        patch: &mut dyn FnMut(
            &mut wefton_state_ports::store::StoredRecord,
        ) -> R<Option<wefton_state_ports::store::StoredRecord>>,
    ) -> R<wefton_state_ports::store::DurableCommit<wefton_state_ports::store::StoredRecord>> {
        let mut row = wefton_state_ports::store::StoredRecord {
            id: id.into(),
            version: 1,
            fields: Default::default(),
        };
        let row = patch(&mut row)?.unwrap();
        Ok(wefton_state_ports::store::DurableCommit { value: row })
    }
    fn update_many(
        &self,
        _: &str,
        _: &[wefton_state_ports::store::VersionedPatch],
    ) -> R<wefton_state_ports::store::DurableCommit<Vec<wefton_state_ports::store::StoredRecord>>>
    {
        unreachable!()
    }
    fn delete(
        &self,
        _: &str,
        _: &str,
        _: Option<u64>,
    ) -> R<wefton_state_ports::store::DurableCommit<bool>> {
        Ok(wefton_state_ports::store::DurableCommit { value: true })
    }
    fn prune(
        &self,
        _: &str,
        _: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
        _: bool,
    ) -> R<Vec<String>> {
        unreachable!()
    }
    fn archive_and_prune(
        &self,
        _: &str,
        _: &str,
        _: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
        _: &mut dyn FnMut(
            &wefton_state_ports::store::StoredRecord,
        ) -> R<wefton_state_ports::store::InsertRecord>,
    ) -> R<wefton_state_ports::store::DurableCommit<Vec<String>>> {
        unreachable!()
    }
    fn commit_audited(
        &self,
        _: &[wefton_state_ports::store::AuditedChange],
        _: &[wefton_state_ports::store::AuditObligation],
    ) -> R<wefton_state_ports::store::DurableCommit<()>> {
        unreachable!()
    }
    fn acquire_file_lock(
        &self,
        _: &Path,
        _: &wefton_state_ports::store::LockOptions,
    ) -> R<Box<dyn wefton_state_ports::store::AdvisoryLock>> {
        unreachable!()
    }
}

struct FakeState(FixtureStore);

impl StatePorts for FakeState {
    fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
        &self.0
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        unreachable!()
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        unreachable!()
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        unreachable!()
    }
    fn project_store(&self, _: &str) -> R<&dyn wefton_state_ports::store::StorePort> {
        unreachable!()
    }
}

fn request_fixture() -> wefton_execution_ports::isolation_backend::CheckExecutionRequest {
    use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
    wefton_execution_ports::isolation_backend::CheckExecutionRequest {
        project_id: "p".into(),
        space_id: "a".into(),
        task_id: "task".into(),
        run_id: "run-fixture".into(),
        limits: None,
        check_limits: None,
        kind: wefton_execution_ports::isolation_backend::CheckSandboxKind::Native,
        sandbox: JsonValue::Null,
        copy_path: "/copy".into(),
        cwd: ".".into(),
        argv: vec!["cargo".into(), "check".into()],
        work_read_write: false,
        deadline: PlatformDeadline {
            operation_id: "test".into(),
            phase: "check".into(),
            remaining_ms: 10_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
        cancel_ref: Some("task".into()),
        output_cap_bytes: 10,
        cancel_slice_ms: 50,
        cleanup_timeout: Duration::from_secs(1),
    }
}

fn sleeper() -> std::process::Command {
    let mut command = std::process::Command::new("/bin/sh");
    command
        .args(["-c", "sleep 30"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

#[test]
fn lnx_d57_check_cargo_mount_mismatch_refused_before_gate() {
    use std::os::unix::fs::MetadataExt;
    let dir = tempfile::tempdir().unwrap();
    let owner = CheckOwner::new(
        dir.path(),
        "fixture".into(),
        Arc::new(FakeState(FixtureStore)),
    )
    .unwrap();
    // How fast a tree ends is not what is checked here, so the cleanup budget
    // only guards against a hang: a loaded computer needs more than a second.
    let mut request = request_fixture();
    request.cleanup_timeout = Duration::from_secs(60);

    let owned = owner.acquire(&request).unwrap();
    let launch = PreparedCheckLaunch {
        command: sleeper(),
        wall_timeout: Duration::from_millis(300),
        cargo_target: Some(wefton_host_state::cargo_targets::TargetMountExpectation {
            dev: u64::MAX,
            ino: u64::MAX,
        }),
        seccomp: None,
        status: None,
    };
    let error = match owner.launch_owned(&request, launch, owned) {
        OwnedCheckLaunch::Refused(error) => error,
        OwnedCheckLaunch::Started { .. } => panic!("mismatched Cargo mount reached the gate"),
        OwnedCheckLaunch::Uncertain(result) => panic!("{}", result.error.message),
    };
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("cargo_target_mount_mismatch".into()))
    );
    assert!(
        error.message.contains("Cargo target mount mismatch")
            && error.message.contains("Cargo 目標掛載不符"),
        "{}",
        error.message
    );

    let guest = Path::new("/tmp/wefton-cargo/target");
    let created = !guest.exists();
    std::fs::create_dir_all(guest).unwrap();
    let meta = std::fs::metadata(guest).unwrap();
    let owned = owner.acquire(&request).unwrap();
    let launch = PreparedCheckLaunch {
        command: sleeper(),
        wall_timeout: Duration::from_secs(10),
        cargo_target: Some(wefton_host_state::cargo_targets::TargetMountExpectation {
            dev: meta.dev(),
            ino: meta.ino(),
        }),
        seccomp: None,
        status: None,
    };
    let mut handle = match owner.launch_owned(&request, launch, owned) {
        OwnedCheckLaunch::Started { handle, .. } => handle,
        OwnedCheckLaunch::Refused(error) => panic!("pinned mount refused: {}", error.message),
        OwnedCheckLaunch::Uncertain(result) => panic!("{}", result.error.message),
    };
    // As the check runner does: an unfinished close answers with nothing and
    // is asked again.
    let until = std::time::Instant::now() + request.cleanup_timeout;
    while handle
        .poll_close(
            wefton_contracts::platform_tree_records::TreeCloseMode::Cancel,
            &request,
            Duration::from_millis(50),
        )
        .is_none()
    {
        assert!(
            std::time::Instant::now() < until,
            "started check must close"
        );
    }
    if created {
        std::fs::remove_dir_all(Path::new("/tmp/wefton-cargo")).unwrap();
    }
}

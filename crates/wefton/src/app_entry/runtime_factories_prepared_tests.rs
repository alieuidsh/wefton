use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

#[cfg(all(target_os = "linux", feature = "test-runtime"))]
#[derive(Default)]
struct FakePreparedState {
    records: Mutex<std::collections::BTreeMap<String, wefton_state_ports::store::StoredRecord>>,
    lease_reads: AtomicUsize,
    cancel_on_read: Option<(Arc<std::sync::atomic::AtomicBool>, usize)>,
    first_read_delay_ms: u64,
}

#[cfg(all(target_os = "linux", feature = "test-runtime"))]
impl wefton_state_ports::store::StorePort for FakePreparedState {
    fn get(
        &self,
        _: &str,
        id: &str,
    ) -> Result<Option<wefton_state_ports::store::StoredRecord>, WeftonError> {
        if id == "meta.muse--install-fixture" {
            let read = self.lease_reads.fetch_add(1, Ordering::SeqCst) + 1;
            if read == 1 && self.first_read_delay_ms > 0 {
                std::thread::sleep(std::time::Duration::from_millis(self.first_read_delay_ms));
            }
            if let Some((explicit, on_read)) = &self.cancel_on_read
                && read == *on_read
            {
                explicit.store(true, Ordering::SeqCst);
            }
        }
        Ok(self.records.lock().unwrap().get(id).cloned())
    }

    fn list(
        &self,
        _: &str,
        _: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
    ) -> Result<Vec<wefton_state_ports::store::StoredRecord>, WeftonError> {
        Ok(self.records.lock().unwrap().values().cloned().collect())
    }

    fn insert(
        &self,
        _: &str,
        record: &wefton_state_ports::store::InsertRecord,
    ) -> Result<
        wefton_state_ports::store::DurableCommit<wefton_state_ports::store::StoredRecord>,
        WeftonError,
    > {
        let stored = wefton_state_ports::store::StoredRecord {
            id: record.id.clone(),
            version: 1,
            fields: record.fields.clone(),
        };
        self.records
            .lock()
            .unwrap()
            .insert(record.id.clone(), stored.clone());
        Ok(wefton_state_ports::store::DurableCommit { value: stored })
    }

    fn update(
        &self,
        _: &str,
        id: &str,
        expected: Option<u64>,
        mutator: &mut dyn FnMut(
            &mut wefton_state_ports::store::StoredRecord,
        ) -> Result<
            Option<wefton_state_ports::store::StoredRecord>,
            WeftonError,
        >,
    ) -> Result<
        wefton_state_ports::store::DurableCommit<wefton_state_ports::store::StoredRecord>,
        WeftonError,
    > {
        let mut records = self.records.lock().unwrap();
        let record = records.get_mut(id).unwrap();
        assert_eq!(Some(record.version), expected);
        let updated = mutator(&mut record.clone())?.unwrap();
        record.fields = updated.fields;
        record.version += 1;
        Ok(wefton_state_ports::store::DurableCommit {
            value: record.clone(),
        })
    }

    fn update_many(
        &self,
        _: &str,
        _: &[wefton_state_ports::store::VersionedPatch],
    ) -> Result<
        wefton_state_ports::store::DurableCommit<Vec<wefton_state_ports::store::StoredRecord>>,
        WeftonError,
    > {
        unreachable!()
    }

    fn delete(
        &self,
        _: &str,
        _: &str,
        _: Option<u64>,
    ) -> Result<wefton_state_ports::store::DurableCommit<bool>, WeftonError> {
        unreachable!()
    }

    fn prune(
        &self,
        _: &str,
        _: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
        _: bool,
    ) -> Result<Vec<String>, WeftonError> {
        unreachable!()
    }

    fn archive_and_prune(
        &self,
        _: &str,
        _: &str,
        _: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
        _: &mut dyn FnMut(
            &wefton_state_ports::store::StoredRecord,
        ) -> Result<wefton_state_ports::store::InsertRecord, WeftonError>,
    ) -> Result<wefton_state_ports::store::DurableCommit<Vec<String>>, WeftonError> {
        unreachable!()
    }

    fn acquire_file_lock(
        &self,
        _: &std::path::Path,
        _: &wefton_state_ports::store::LockOptions,
    ) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
        Ok(Box::new(wefton_testkit::FakeAdvisoryLock::new()))
    }

    fn commit_audited(
        &self,
        _: &[wefton_state_ports::store::AuditedChange],
        _: &[wefton_state_ports::store::AuditObligation],
    ) -> Result<wefton_state_ports::store::DurableCommit<()>, WeftonError> {
        unreachable!()
    }
}

#[cfg(all(target_os = "linux", feature = "test-runtime"))]
impl wefton_state_ports::audit::AuditPort for FakePreparedState {
    fn read_tail(
        &self,
        _: usize,
        _: &mut dyn FnMut(u64),
    ) -> Result<Vec<wefton_state_ports::audit::AuditRecord>, WeftonError> {
        unreachable!()
    }

    fn read_since(
        &self,
        _: u64,
        _: &mut dyn FnMut(u64),
    ) -> Result<Vec<wefton_state_ports::audit::AuditRecord>, WeftonError> {
        unreachable!()
    }

    fn append(
        &self,
        _: &wefton_state_ports::audit::SanitizedAuditEvent,
        _: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditRecord, WeftonError> {
        unreachable!()
    }

    fn verify(
        &self,
        _: &wefton_state_ports::audit::AuditVerifyOptions,
        _: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditVerification, WeftonError> {
        unreachable!()
    }

    fn archive(
        &self,
        _: &wefton_state_ports::audit::AuditArchiveRequest,
        _: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditArchiveResult, WeftonError> {
        unreachable!()
    }
}

#[cfg(all(target_os = "linux", feature = "test-runtime"))]
impl wefton_state_ports::store::StatePorts for FakePreparedState {
    fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
        self
    }

    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        self
    }

    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        unreachable!()
    }

    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        unreachable!()
    }

    fn project_store(
        &self,
        _: &str,
    ) -> Result<&dyn wefton_state_ports::store::StorePort, WeftonError> {
        Ok(self)
    }
}

#[cfg(all(target_os = "linux", feature = "test-runtime"))]
type PreparedFixture = (
    super::super::PreparedMuseProcess,
    Arc<AtomicUsize>,
    Arc<dyn wefton_state_ports::store::StatePorts>,
);

#[cfg(all(target_os = "linux", feature = "test-runtime"))]
#[rustfmt::skip]
fn prepared_process(_root: &std::path::Path, explicit: Arc<std::sync::atomic::AtomicBool>) -> PreparedFixture {
    prepared_process_inner(explicit, None, 0, false)
}

#[cfg(all(target_os = "linux", feature = "test-runtime"))]
#[rustfmt::skip]
fn prepared_process_try(explicit: Arc<std::sync::atomic::AtomicBool>, canonical: &str) -> Result<PreparedFixture, WeftonError> {
    prepared_process_inner_result(explicit, None, 0, false, canonical)
}

#[cfg(all(target_os = "linux", feature = "test-runtime"))]
#[rustfmt::skip]
fn prepared_process_inner(explicit: Arc<std::sync::atomic::AtomicBool>, cancel_on_read: Option<usize>, first_read_delay_ms: u64, forge_started: bool) -> PreparedFixture {
    prepared_process_inner_result(explicit, cancel_on_read, first_read_delay_ms, forge_started, "muse").unwrap()
}

#[cfg(all(target_os = "linux", feature = "test-runtime"))]
#[rustfmt::skip]
fn prepared_process_inner_result(explicit: Arc<std::sync::atomic::AtomicBool>, cancel_on_read: Option<usize>, first_read_delay_ms: u64, forge_started: bool, canonical: &str) -> Result<PreparedFixture, WeftonError> {
    let fake = FakePreparedState { cancel_on_read: cancel_on_read.map(|on_read| (explicit.clone(), on_read)), first_read_delay_ms, ..FakePreparedState::default() };
    let state: Arc<dyn wefton_state_ports::store::StatePorts> = Arc::new(fake);
    let mut spawn = spawn_request(Vec::new());
    spawn.runtime_id = "meta.muse".into();
    spawn.mode = "one-shot".into();
    spawn.scope.os = "windows".into();
    spawn.work.scope = spawn.scope.clone();
    spawn.work.runtime_id = "meta.muse".into();
    spawn.work.mode = "one-shot".into();
    spawn.lease.scope = spawn.scope.clone();
    spawn.lease.runtime_id = "meta.muse".into();
    spawn.lease.expires_at_utc = std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
    spawn.version.runtime_id = "meta.muse".into();
    spawn.version.mode = "one-shot".into();
    spawn.version.selected_version = "v".into();
    spawn.version.canonical_executable_identity = canonical.into();
    spawn.cancel_ref = "cancel".into();
    let mut open = open_request("agent-fixture", false);
    open.runtime_id = "meta.muse".into();
    open.mode = "one-shot".into();
    open.cancellation_ref = "cancel".into();
    open.model = wefton_contracts::wire_model::WireModelId::resolve(
        open.runtime_id.as_str(),
        &[],
        Some("model-a"),
    );
    open.cwd = "/host/worktree".into();
    let store = state.project_store("project-fixture").unwrap();
    store.insert("native-leases", &wefton_state_ports::store::InsertRecord { id: "meta.muse--install-fixture".into(), fields: std::collections::BTreeMap::from([("record_version".into(), JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1))), ("high_water_fence".into(), JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1))), ("leases".into(), JsonValue::Array(vec![JsonValue::Object(std::collections::BTreeMap::from([("lease_id".into(), JsonValue::String("lease-fixture".into())), ("fencing_revision".into(), JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1))), ("owner_epoch".into(), JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1))), ("expires_at_utc".into(), JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(4_102_444_800_000)))]))]))]) }).unwrap();
    wefton_sessions::sessions::recovery_identity::claim_work(&spawn.work, store).unwrap();
    let evidence = wefton_execution_ports::transport::PreparedMuseEvidence::new(spawn.clone(), &open, std::time::Instant::now()).unwrap();
    let session = wefton_sessions::session_command::SessionPreparedMuse::test_fixture(spawn.clone(), evidence, state.clone(), spawn.work.clone(), spawn.lease.clone(), Arc::new(std::sync::atomic::AtomicBool::new(false)), explicit, open.deadline.expires_at).unwrap();
    let mut started = started();
    started.work = spawn.work.clone();
    started.selected_version = spawn.version.clone();
    started.scope = spawn.scope.clone();
    started.tree.scope = spawn.scope.clone();
    started.effective_policy_revision = spawn.policy.policy_revision;
    let child_tree = started.tree.clone();
    if forge_started {
        started.tree.tree_id = "forged-tree".into();
    }
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = calls.clone();
    let process = super::super::PreparedMuseProcess::new(session, open, Box::new(move |_invocation| { counted.fetch_add(1, Ordering::SeqCst); Ok(super::super::VerifiedPreparedStart::new(started.clone(), wefton_execution_ports::process::ChildHandle { tree: child_tree.clone(), stdin: Box::new(std::io::sink()), stdout: Box::new(std::io::empty()), stderr: Box::new(std::io::empty()) })) }))?;
    Ok((process, calls, state))
}

#[cfg(all(target_os = "linux", feature = "test-runtime"))]
#[rustfmt::skip]
fn prepared_request() -> wefton_execution_ports::process::ProcessSpawnRequest {
    wefton_execution_ports::process::ProcessSpawnRequest {
        command: "muse".into(),
        argv: vec!["exec".into(), "--json".into(), "--disable-approval".into(), "--trust-workspace".into(), "--model".into(), "model-a".into(), "hello".into()],
        cwd: "/host/worktree".into(),
        environment: Default::default(),
        controls: wefton_execution_ports::process::SpawnControls::none(),
        deadline: deadline("op-prepared"),
    }
}

#[cfg(all(target_os = "linux", feature = "test-runtime"))]
fn held_lease_ids(state: &Arc<dyn wefton_state_ports::store::StatePorts>) -> Vec<String> {
    let record = state
        .project_store("project-fixture")
        .unwrap()
        .get("native-leases", "meta.muse--install-fixture")
        .unwrap()
        .unwrap();
    match record.fields.get("leases") {
        Some(JsonValue::Array(rows)) => rows
            .iter()
            .filter_map(|row| match row {
                JsonValue::Object(fields) => match fields.get("lease_id") {
                    Some(JsonValue::String(id)) => Some(id.clone()),
                    _ => None,
                },
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

#[cfg(all(target_os = "linux", feature = "test-runtime"))]
#[test]
fn rt_prepared_muse_process_denies_unsealed_paths() {
    use wefton_execution_ports::process::{ProcessPort, SpawnOutcome};
    let root = tempfile::tempdir().unwrap();
    let request = prepared_request();
    let (process, calls, _state) = prepared_process(
        root.path(),
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
    );
    assert!(process.spawn(&request).is_err());
    assert!(process.spawn_detached(&request).is_err());
    assert!(
        process
            .wait_exit(&owned_tree(), &deadline("op-prepared"))
            .is_err()
    );
    let mut mismatched = request.clone();
    mismatched.command = "cmd.exe".into();
    assert!(matches!(
        process.spawn_owned(&mismatched),
        SpawnOutcome::Refused(_)
    ));
    assert!(matches!(
        process.spawn_owned(&request),
        SpawnOutcome::Refused(_)
    ));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let (honest, calls, _state) = prepared_process(
        root.path(),
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
    );
    assert!(matches!(
        honest.spawn_owned(&request),
        SpawnOutcome::Started(_)
    ));
    assert!(matches!(
        honest.spawn_owned(&request),
        SpawnOutcome::Refused(_)
    ));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let (shared, calls, _state) = prepared_process(
        root.path(),
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
    );
    let shared = Arc::new(shared);
    let outcomes: Vec<_> = (0..8)
        .map(|_| {
            let shared = shared.clone();
            let request = request.clone();
            std::thread::spawn(move || {
                matches!(shared.spawn_owned(&request), SpawnOutcome::Started(_))
            })
        })
        .collect::<Vec<_>>()
        .into_iter()
        .map(|handle| handle.join().unwrap())
        .collect();
    assert_eq!(outcomes.iter().filter(|started| **started).count(), 1);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let explicit = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let (cancelled, calls, state) = prepared_process(root.path(), explicit);
    assert!(matches!(
        cancelled.spawn_owned(&request),
        SpawnOutcome::Refused(_)
    ));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let record = state
        .project_store("project-fixture")
        .unwrap()
        .get("native-leases", "meta.muse--install-fixture")
        .unwrap()
        .unwrap();
    assert!(matches!(record.fields.get("leases"), Some(JsonValue::Array(rows)) if rows.is_empty()));
    let (expired, calls, _state) = prepared_process(
        root.path(),
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
    );
    let mut expired_request = request.clone();
    expired_request.deadline.remaining_ms = 0;
    assert!(matches!(
        expired.spawn_owned(&expired_request),
        SpawnOutcome::Refused(_)
    ));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[cfg(all(target_os = "linux", feature = "test-runtime"))]
#[test]
fn rt_prepared_adapter_refuses_cancel_during_final_lease_read() {
    use wefton_execution_ports::process::{ProcessPort, SpawnOutcome};
    let root = tempfile::tempdir().unwrap();
    let request = prepared_request();
    let (process, calls, _state) = prepared_process_inner(
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
        Some(2),
        0,
        false,
    );
    let _ = root.path();
    assert!(
        matches!(process.spawn_owned(&request), SpawnOutcome::Refused(_)),
        "cancelled during final lease read but starter was invoked"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[cfg(all(target_os = "linux", feature = "test-runtime"))]
#[test]
fn rt_prepared_concurrent_winner_holds_session_and_lease() {
    use wefton_execution_ports::process::{ProcessPort, SpawnOutcome};
    let root = tempfile::tempdir().unwrap();
    let _ = root.path();
    let request = prepared_request();
    let (shared, calls, state) = prepared_process_inner(
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
        None,
        300,
        false,
    );
    let shared = Arc::new(shared);
    let barrier = Arc::new(std::sync::Barrier::new(8));
    let outcomes: Vec<_> = (0..8)
        .map(|_| {
            let shared = shared.clone();
            let barrier = barrier.clone();
            let request = request.clone();
            std::thread::spawn(move || {
                barrier.wait();
                matches!(shared.spawn_owned(&request), SpawnOutcome::Started(_))
            })
        })
        .collect::<Vec<_>>()
        .into_iter()
        .map(|handle| handle.join().unwrap())
        .collect();
    assert_eq!(outcomes.iter().filter(|started| **started).count(), 1);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        held_lease_ids(&state),
        vec!["lease-fixture".to_string()],
        "winning starter did not hold the session lease"
    );
}

#[cfg(all(target_os = "linux", feature = "test-runtime"))]
#[test]
fn rt_prepared_forged_started_handoff_is_refused() {
    use wefton_execution_ports::process::{ProcessPort, SpawnOutcome};
    let root = tempfile::tempdir().unwrap();
    let _ = root.path();
    let request = prepared_request();
    let (process, calls, state) = prepared_process_inner(
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
        None,
        0,
        true,
    );
    assert!(
        matches!(process.spawn_owned(&request), SpawnOutcome::Refused(_)),
        "generic child handle was promoted to Started without a verified handoff"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    drop(process);
    assert!(
        held_lease_ids(&state).is_empty(),
        "forged handoff kept the unstarted lease held"
    );
}

#[cfg(all(target_os = "linux", feature = "test-runtime"))]
#[test]
fn rt_prepared_sealed_policy_comes_from_preparation() {
    assert!(
        prepared_process_try(Arc::new(std::sync::atomic::AtomicBool::new(false)), "muse").is_ok(),
        "sealed muse preparation must arm the adapter"
    );
    assert!(
        prepared_process_try(
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
            "cmd.exe"
        )
        .is_err(),
        "caller-supplied executable expectation must not override the sealed preparation"
    );
}

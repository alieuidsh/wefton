use super::*;
use crate::session_command::turn_context::tests::FakeStore;
use std::sync::Mutex;
use std::time::{Duration, UNIX_EPOCH};
use wefton_contracts::turn_contract as tc;
use wefton_foundation::core_error::JsonNumber;
use wefton_foundation::redact::held_value_registry;
use wefton_state_ports::store::{AdvisoryLock, DurableCommit, LockOptions, VersionedPatch};

#[derive(Default)]
struct Store {
    inner: FakeStore,
    audits: Mutex<Vec<AuditObligation>>,
}
#[rustfmt::skip]
impl StorePort for Store {
    fn get(&self, c:&str, id:&str)->Result<Option<StoredRecord>,WeftonError>{self.inner.get(c,id)}
    fn list(&self,c:&str,p:&dyn Fn(&StoredRecord)->bool)->Result<Vec<StoredRecord>,WeftonError>{self.inner.list(c,p)}
    fn insert(&self,c:&str,r:&InsertRecord)->Result<DurableCommit<StoredRecord>,WeftonError>{self.inner.insert(c,r)}
    fn update(&self,c:&str,id:&str,v:Option<u64>,f:&mut dyn FnMut(&mut StoredRecord)->Result<Option<StoredRecord>,WeftonError>)->Result<DurableCommit<StoredRecord>,WeftonError>{self.inner.update(c,id,v,f)}
    fn update_many(&self,c:&str,p:&[VersionedPatch])->Result<DurableCommit<Vec<StoredRecord>>,WeftonError>{self.inner.update_many(c,p)}
    fn delete(&self,c:&str,id:&str,v:Option<u64>)->Result<DurableCommit<bool>,WeftonError>{self.inner.delete(c,id,v)}
    fn prune(&self,c:&str,p:&dyn Fn(&StoredRecord)->bool,l:bool)->Result<Vec<String>,WeftonError>{self.inner.prune(c,p,l)}
    fn archive_and_prune(&self,c:&str,a:&str,p:&dyn Fn(&StoredRecord)->bool,f:&mut dyn FnMut(&StoredRecord)->Result<InsertRecord,WeftonError>)->Result<DurableCommit<Vec<String>>,WeftonError>{self.inner.archive_and_prune(c,a,p,f)}
    fn acquire_file_lock(&self,p:&std::path::Path,o:&LockOptions)->Result<Box<dyn AdvisoryLock>,WeftonError>{self.inner.acquire_file_lock(p,o)}
    fn commit_audited(&self, changes:&[AuditedChange], obligations:&[AuditObligation])->Result<DurableCommit<()>,WeftonError>{
        wefton_state_ports::store::validate_audited_batch(changes,obligations)?;
        let mut rows=self.inner.0.lock().unwrap(); let mut next=rows.clone();
        for change in changes { match change {
            AuditedChange::Insert{collection,record}=>{let key=(collection.clone(),record.id.clone());if next.contains_key(&key){return Err(failure(ErrorCode::Conflict,"duplicate"));} next.insert(key,StoredRecord{id:record.id.clone(),version:1,fields:record.fields.clone()});},
            AuditedChange::Replace{collection,record}=>{let key=(collection.clone(),record.id.clone());if next.get(&key).map(|r|r.version)!=Some(record.version){return Err(failure(ErrorCode::Conflict,"stale"));}let mut row=record.clone();row.version+=1;next.insert(key,row);},
            _=>panic!("unexpected change"),
        }}
        *rows=next;self.audits.lock().unwrap().extend_from_slice(obligations);Ok(DurableCommit{value:()})
    }
}
struct Plugins(&'static str);
impl wefton_feature_ports::plugins::PluginService for Plugins {
    fn manifest_inventory(
        &self,
    ) -> Result<Vec<wefton_feature_ports::plugins::ManifestEntry>, WeftonError> {
        Ok(vec![wefton_feature_ports::plugins::ManifestEntry {
            id: "runtime.r".into(),
            state: wefton_contracts::proto_vocab::PluginState::Installed,
            path: None,
            plugin_version: self.0.into(),
            digest: "digest".into(),
            command: None,
            serve: false,
            report_tested_at: None,
            report_status: None,
            fixture: true,
            manifest: JsonValue::Object(BTreeMap::new()),
        }])
    }
    fn approve(
        &self,
        _: &str,
    ) -> Result<wefton_feature_ports::plugins::ManifestEntry, WeftonError> {
        panic!("unexpected approve")
    }
    fn probe(&self, _: &str) -> Result<wefton_feature_ports::plugins::ProbeReport, WeftonError> {
        panic!("unexpected probe")
    }
}
struct Transport {
    result: Result<String, WeftonError>,
    calls: Mutex<Vec<Option<String>>>,
}
impl TransportPort for Transport {
    fn open_runtime(&self, _: &RuntimeOpenRequest) -> Result<String, WeftonError> {
        self.calls.lock().unwrap().push(None);
        self.result.clone()
    }
    fn resume_runtime(&self, id: &str, _: &RuntimeOpenRequest) -> Result<String, WeftonError> {
        self.calls.lock().unwrap().push(Some(id.into()));
        self.result.clone()
    }
    fn send_turn(
        &self,
        _: &tc::TurnRequest,
        _: &mut dyn FnMut(tc::TurnEvent),
    ) -> Result<tc::TurnResult, WeftonError> {
        panic!("unexpected turn")
    }
    fn steer(
        &self,
        _: &wefton_contracts::steer::SteerRequest,
    ) -> Result<wefton_contracts::steer::SteerOutcome, WeftonError> {
        panic!("unexpected steer")
    }
    fn interrupt(&self, _: &tc::CancellationRequest) -> Result<tc::TurnResult, WeftonError> {
        panic!("unexpected interrupt")
    }
    fn drain(&self, request: &tc::CloseRequest) -> tc::CloseResult {
        tc::CloseResult {
            runtime_session_id: request.runtime_session_id.clone(),
            cleanup: tc::CleanupStatus::VerifiedStopped,
            reason: None,
        }
    }
}
fn work() -> WorkIdentity {
    WorkIdentity {
        interface_revision: "v1".into(),
        schema_version: 1,
        request_id: "r1".into(),
        scope: wefton_contracts::platform_records::PlatformScope {
            os: "linux".into(),
            user_identity: "user".into(),
            data_dir_identity: "data".into(),
            project_id: Some("p1".into()),
        },
        reason_code: "session_turn".into(),
        project_id: "p1".into(),
        agent_id: "a1".into(),
        run_id: "run".into(),
        session_id: "s1".into(),
        turn_id: Some("t1".into()),
        attempt_id: "attempt".into(),
        request_message_ids: vec!["m1".into()],
        task_ids: vec![],
        runtime_id: "runtime.r".into(),
        mode: "foreground".into(),
        context_identity_ref: "context".into(),
        owner_epoch: 1,
        checkpoint_ref: None,
        stop_intent_revision: 0,
        predecessor_attempt_id: None,
    }
}
fn admitted() -> crate::turn_admission::AdmittedTurn {
    let key = crate::turn_admission::TurnAdmissionKey {
        project_id: "p1".into(),
        runtime_plugin_id: "runtime.r".into(),
        agent_id: "a1".into(),
        actor: "agent:a1".into(),
        model: None,
        attempt: 1,
        ignore_quota: false,
    };
    crate::turn_admission::AdmittedTurn::fixture(
        wefton_feature_ports::usage::TurnReservationRequest {
            project_id: "p1".into(),
            runtime_plugin_id: "runtime.r".into(),
            agent_id: "a1".into(),
            message_id: "m1".into(),
            attempt: 1,
            now: UNIX_EPOCH,
        },
        "reservation",
        &key,
    )
}
fn pins() -> ContinuityInputs {
    ContinuityInputs {
        transport: "runtime.r".into(),
        plugin_version: Some("v1".into()),
        plugin_digest: None,
        model: None,
        effort: None,
        write_access: RuntimeWriteAccess::Read,
        cwd: "/workspace".into(),
        instructions_digest: super::super::host_launch_inputs::digest("first message"),
        updated_at: "2026-11-17T00:00:00.000Z".into(),
    }
}
fn request() -> RuntimeOpenRequest {
    RuntimeOpenRequest {
        account_login_ref: None,
        retained_backend: None,
        prepared_windows_muse: None,
        runtime_id: "runtime.r".into(),
        mode: "foreground".into(),
        plugin_version: "v1".into(),
        model: None,
        effort: None,
        write_access: RuntimeWriteAccess::Read,
        cwd: "/workspace".into(),
        scope: wefton_execution_ports::transport::LaunchScope {
            project_id: "p1".into(),
            agent_id: "a1".into(),
            session_id: "s1".into(),
            mode: RuntimeWriteAccess::Read,
        },
        deadline: wefton_contracts::turn_contract::TurnDeadline {
            expires_at: std::time::Instant::now() + Duration::from_secs(60),
            cleanup_budget: Duration::from_secs(1),
        },
        cancellation_ref: "cancel".into(),
        session_id: None,
        compact: false,
    }
}
fn obligation() -> AuditObligation {
    let key = "audit.obligation/74657374";
    let event = wefton_state_ports::audit::sanitize_audit_event(
        "agent:a1",
        "session.open",
        &JsonValue::String("p1".into()),
        &JsonValue::Null,
        &JsonValue::Object(BTreeMap::from([(
            "outboxKey".into(),
            JsonValue::String(key.into()),
        )])),
        &held_value_registry(),
    )
    .unwrap();
    AuditObligation {
        key: key.into(),
        after_seq: 0,
        event,
    }
}
fn seed(store: &Store, id: &str) -> StoredRecord {
    let p = pins();
    let row = crate::continuity::RuntimeSessionRecord {
        role_prompt_sent: true,
        transport: p.transport,
        runtime_session_id: id.into(),
        plugin_version: p.plugin_version,
        model: p.model,
        effort: p.effort,
        write_access: p.write_access,
        cwd: p.cwd,
        instructions_digest: p.instructions_digest,
        updated_at: p.updated_at,
    };
    store
        .insert(
            &crate::continuity::runtime_sessions_collection(),
            &InsertRecord {
                id: "a1".into(),
                fields: crate::continuity::record_to_fields(&row),
            },
        )
        .unwrap()
        .value
}

#[test]
fn launches_records_resumes_and_settles_failure() {
    for (existing, result, expected_calls, expected_audits) in [
        (None, Ok("fresh"), vec![None], 1),
        (Some("old"), Ok("old"), vec![Some("old".into())], 0),
        (Some("old"), Ok("new"), vec![Some("old".into())], 1),
        (None, Err(()), vec![None], 0),
    ] {
        let store = Store::default();
        let saved = existing.map(|id| seed(&store, id));
        let transport = Transport {
            result: result
                .map(str::to_owned)
                .map_err(|_| failure(ErrorCode::IoError, "launch_failed")),
            calls: Mutex::new(vec![]),
        };
        let (request, work, admitted, pins, obligation) =
            (request(), work(), admitted(), pins(), obligation());
        let inputs = LaunchInputs {
            runtime_labels: &Default::default(),
            transport: &transport,
            plugins: &Plugins("v1"),
            request: &request,
            work: &work,
            admitted: &admitted,
            runtime_session_id: existing,
            review_resume: false,
            expected_continuity: saved.as_ref(),
            record_context: None,
            skill_ids: None,
            context_message: None,
            continuity: &pins,
            lock_store: &store,
            project_store: &store,
            obligations: std::slice::from_ref(&obligation),
            binding: &|_| Ok(None),
            forget_resume: &|_| Ok(()),
            gate: &|| Ok(()),
        };
        let refunds = std::cell::Cell::new(0);
        let relays = std::cell::Cell::new(0);
        let outcome = launch(
            &inputs,
            &mut |_| {
                refunds.set(refunds.get() + 1);
                Ok(true)
            },
            &mut || {
                relays.set(relays.get() + 1);
                Ok(())
            },
        );
        assert_eq!(*transport.calls.lock().unwrap(), expected_calls);
        assert_eq!(store.audits.lock().unwrap().len(), expected_audits);
        // One pre-open flush of any pending audit, plus one relay after a
        // new commit.
        assert_eq!(relays.get(), expected_audits + 1);
        match result {
            Ok(id) => {
                assert_eq!(outcome.unwrap(), id);
                assert_eq!(refunds.get(), 0);
                assert_eq!(
                    crate::continuity::get(&store, "a1")
                        .unwrap()
                        .unwrap()
                        .0
                        .runtime_session_id,
                    id
                );
            }
            Err(()) => {
                let error = outcome.unwrap_err();
                assert_eq!(error.code, ErrorCode::IoError);
                assert_eq!(
                    error.details.get("send_state"),
                    Some(&JsonValue::String("not_sent".into()))
                );
                assert_eq!(refunds.get(), 1);
                assert!(crate::continuity::get(&store, "a1").unwrap().is_none());
            }
        }
    }
}

#[test]
fn stale_continuity_refuses_before_transport_and_refunds() {
    let store = Store::default();
    let saved = seed(&store, "old");
    store
        .update(
            &crate::continuity::runtime_sessions_collection(),
            "a1",
            Some(saved.version),
            &mut |row| {
                row.fields
                    .insert("runtimeSessionId".into(), JsonValue::String("other".into()));
                Ok(None)
            },
        )
        .unwrap();
    let transport = Transport {
        result: Ok("new".into()),
        calls: Mutex::new(vec![]),
    };
    let (request, work, admitted, pins, obligation) =
        (request(), work(), admitted(), pins(), obligation());
    let input = LaunchInputs {
        runtime_labels: &Default::default(),
        transport: &transport,
        plugins: &Plugins("v1"),
        request: &request,
        work: &work,
        admitted: &admitted,
        runtime_session_id: Some("old"),
        review_resume: false,
        expected_continuity: Some(&saved),
        record_context: None,
        skill_ids: None,
        context_message: None,
        continuity: &pins,
        lock_store: &store,
        project_store: &store,
        obligations: std::slice::from_ref(&obligation),
        binding: &|_| Ok(None),
        forget_resume: &|_| Ok(()),
        gate: &|| Ok(()),
    };
    let refunds = std::cell::Cell::new(0);
    let error = launch(
        &input,
        &mut |_| {
            refunds.set(refunds.get() + 1);
            Ok(true)
        },
        &mut || Ok(()),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(refunds.get(), 1);
    assert!(transport.calls.lock().unwrap().is_empty());
    assert!(store.audits.lock().unwrap().is_empty());
}

#[test]
fn unavailable_owner_refuses_and_settles_the_admission() {
    let work = work();
    let admitted = admitted();
    let calls = std::cell::Cell::new(0);
    let error = unavailable(&work, &admitted, &mut |actual| {
        assert_eq!(actual.reservation_id(), "reservation");
        calls.set(calls.get() + 1);
        Ok(true)
    });
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(
            "runtime_launch_owner_unavailable".into()
        ))
    );
    assert_eq!(
        error.details.get("send_state"),
        Some(&JsonValue::String("not_sent".into()))
    );
    assert_eq!(
        error.details.get("refund_applied"),
        Some(&JsonValue::Bool(true))
    );
    assert_eq!(calls.get(), 1);
}

#[test]
fn wrong_inventory_version_refuses_and_refunds_before_open() {
    let store = Store::default();
    let transport = Transport {
        result: Ok("unexpected".into()),
        calls: Mutex::new(vec![]),
    };
    let (request, work, admitted, pins, obligation) =
        (request(), work(), admitted(), pins(), obligation());
    let input = LaunchInputs {
        runtime_labels: &Default::default(),
        transport: &transport,
        plugins: &Plugins("2.0.0"),
        request: &request,
        work: &work,
        admitted: &admitted,
        runtime_session_id: None,
        review_resume: false,
        expected_continuity: None,
        record_context: None,
        skill_ids: None,
        context_message: None,
        continuity: &pins,
        lock_store: &store,
        project_store: &store,
        obligations: std::slice::from_ref(&obligation),
        binding: &|_| Ok(None),
        forget_resume: &|_| Ok(()),
        gate: &|| Ok(()),
    };
    let refunded = std::cell::Cell::new(false);
    let error = launch(
        &input,
        &mut |_| {
            refunded.set(true);
            Ok(true)
        },
        &mut || Ok(()),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::IntegrityFailure);
    assert_eq!(
        error.details.get("send_state"),
        Some(&JsonValue::String("not_sent".into()))
    );
    assert!(refunded.get());
    assert!(transport.calls.lock().unwrap().is_empty());
}

#[test]
fn admitted_version_is_read_from_inventory_and_missing_refunds() {
    let work = work();
    let admitted = admitted();
    let refunds = std::cell::Cell::new(0);
    let mut refund = |_: &crate::turn_admission::AdmittedTurn| {
        refunds.set(refunds.get() + 1);
        Ok(true)
    };
    assert_eq!(
        prepare_identity(&Plugins("2.3.4"), &work, &admitted, &mut refund)
            .unwrap()
            .0,
        "2.3.4"
    );
    assert_eq!(refunds.get(), 0);
    let mut missing = work.clone();
    missing.runtime_id = "absent.plugin".into();
    let error = prepare_identity(&Plugins("2.3.4"), &missing, &admitted, &mut refund).unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(
        error.details.get("send_state"),
        Some(&JsonValue::String("not_sent".into()))
    );
    assert_eq!(
        error.details.get("refund_applied"),
        Some(&JsonValue::Bool(true))
    );
    assert_eq!(refunds.get(), 1);
}

#[test]
fn committed_launch_relay_failure_is_recovered_on_next_launch_without_resend() {
    // Fault injection: the relay right after the continuity commit (a
    // pending audit exists) fails once. The next launch of the same
    // committed turn must relay the pending audit without opening a new
    // runtime session or committing again.
    let store = Store::default();
    let transport = Transport {
        result: Ok("fresh".into()),
        calls: Mutex::new(vec![]),
    };
    let (request, work, admitted, pins, obligation) =
        (request(), work(), admitted(), pins(), obligation());
    let relay_calls = std::cell::Cell::new(0usize);
    let injected = std::cell::Cell::new(false);
    let mut relay = || {
        relay_calls.set(relay_calls.get() + 1);
        // Fail only the relay that follows a real commit (pending audit
        // present), exactly once; later relays of the pending audit pass.
        if !injected.get() && !store.audits.lock().unwrap().is_empty() {
            injected.set(true);
            Err(failure(ErrorCode::IoError, "relay_failed"))
        } else {
            Ok(())
        }
    };
    let first = LaunchInputs {
        runtime_labels: &Default::default(),
        transport: &transport,
        plugins: &Plugins("v1"),
        request: &request,
        work: &work,
        admitted: &admitted,
        runtime_session_id: None,
        review_resume: false,
        expected_continuity: None,
        record_context: None,
        skill_ids: None,
        context_message: None,
        continuity: &pins,
        lock_store: &store,
        project_store: &store,
        obligations: std::slice::from_ref(&obligation),
        binding: &|_| Ok(None),
        forget_resume: &|_| Ok(()),
        gate: &|| Ok(()),
    };
    let error = launch(&first, &mut |_| Ok(true), &mut relay).unwrap_err();
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(
            "runtime_continuity_audit_pending".into()
        ))
    );
    assert_eq!(error.details.get("committed"), Some(&JsonValue::Bool(true)));
    assert!(error.message.contains("rerun"), "{}", error.message);
    assert!(error.message.contains("重新執行同一"), "{}", error.message);
    // The commit landed even though the relay failed.
    let committed_row = store
        .get(&crate::continuity::runtime_sessions_collection(), "a1")
        .unwrap()
        .expect("continuity committed before relay failure");
    assert_eq!(store.audits.lock().unwrap().len(), 1);
    let calls_after_first = relay_calls.get();
    // Second session run for the same committed turn: resume by id, relay
    // the pending audit, succeed without a second commit.
    let second = LaunchInputs {
        runtime_labels: &Default::default(),
        transport: &transport,
        plugins: &Plugins("v1"),
        request: &request,
        work: &work,
        admitted: &admitted,
        runtime_session_id: Some("fresh"),
        review_resume: false,
        expected_continuity: Some(&committed_row),
        record_context: None,
        skill_ids: None,
        context_message: None,
        continuity: &pins,
        lock_store: &store,
        project_store: &store,
        obligations: std::slice::from_ref(&obligation),
        binding: &|_| Ok(None),
        forget_resume: &|_| Ok(()),
        gate: &|| Ok(()),
    };
    let refunds = std::cell::Cell::new(0);
    assert_eq!(
        launch(
            &second,
            &mut |_| {
                refunds.set(refunds.get() + 1);
                Ok(true)
            },
            &mut relay,
        )
        .unwrap(),
        "fresh"
    );
    assert_eq!(refunds.get(), 0);
    assert!(
        relay_calls.get() > calls_after_first,
        "second launch must relay the pending audit (calls {} -> {})",
        calls_after_first,
        relay_calls.get()
    );
    assert_eq!(
        *transport.calls.lock().unwrap(),
        vec![None, Some("fresh".into())],
        "resume the committed session, never open a new one"
    );
    assert_eq!(
        store.audits.lock().unwrap().len(),
        1,
        "no duplicate commit/send on recovery"
    );
    assert_eq!(
        crate::continuity::get(&store, "a1")
            .unwrap()
            .unwrap()
            .0
            .runtime_session_id,
        "fresh"
    );
}

#[path = "host_launch_fixture.rs"]
mod retained_fixture;

fn run_row(store: &Store, kind: &str) -> Option<StoredRecord> {
    let rows = store
        .list(crate::session_command::host_run_record::COLLECTION, &|row| {
            matches!(row.fields.get("kind"), Some(JsonValue::String(found)) if found == kind)
        })
        .unwrap();
    assert!(rows.len() <= 1, "one {kind} row per attempt: {rows:?}");
    rows.into_iter().next()
}
fn row_text(row: &StoredRecord, name: &str) -> String {
    match row.fields.get(name) {
        Some(JsonValue::String(value)) => value.clone(),
        other => panic!("field {name} is not a string: {other:?}"),
    }
}

#[test]
fn launch_with_retained_binding_records_started_rows() {
    let store = Store::default();
    let transport = Transport {
        result: Ok("fresh".into()),
        calls: Mutex::new(vec![]),
    };
    let request = RuntimeOpenRequest {
        retained_backend: Some(retained_fixture::binding()),
        ..request()
    };
    let (work, admitted, pins, obligation) = (work(), admitted(), pins(), obligation());
    let input = LaunchInputs {
        runtime_labels: &Default::default(),
        transport: &transport,
        plugins: &Plugins("v1"),
        request: &request,
        work: &work,
        admitted: &admitted,
        runtime_session_id: None,
        review_resume: false,
        expected_continuity: None,
        record_context: None,
        skill_ids: None,
        context_message: None,
        continuity: &pins,
        lock_store: &store,
        project_store: &store,
        obligations: std::slice::from_ref(&obligation),
        binding: &|_| Ok(None),
        forget_resume: &|_| Ok(()),
        gate: &|| Ok(()),
    };
    assert_eq!(
        launch(&input, &mut |_| Ok(true), &mut || Ok(())).unwrap(),
        "fresh"
    );
    let isolation = run_row(&store, "isolation").expect("an isolation row");
    assert_eq!(row_text(&isolation, "result"), "started");
    assert_eq!(row_text(&isolation, "action"), "open_runtime");
    assert_eq!(row_text(&isolation, "leaseId"), "lease-fixture");
    assert_eq!(row_text(&isolation, "installId"), "install-fixture");
    assert_eq!(
        row_text(&isolation, "backendInvocationId"),
        "invocation-fixture"
    );
    assert_eq!(row_text(&isolation, "runtimeSessionId"), "fresh");
    assert_eq!(row_text(&isolation, "launchVersionRef"), "v");
    assert_eq!(row_text(&isolation, "profileRef"), "profile-fixture");
    assert_eq!(row_text(&isolation, "spawnRequestId"), "req-spawn-1");
    assert_eq!(
        row_text(&isolation, "startedAt"),
        "1970-01-01T00:00:00.000Z"
    );
    assert_eq!(
        isolation.fields.get("effectivePolicyRevision"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(7)))
    );
    let tree = run_row(&store, "owned-process-tree").expect("an owned process tree row");
    assert_eq!(row_text(&tree, "result"), "owned");
    assert_eq!(row_text(&tree, "treeId"), "tree-fixture");
    assert_eq!(row_text(&tree, "supervisionMechanism"), "processgroup");
    assert_eq!(
        tree.fields.get("rootPid"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(42)))
    );
    assert_eq!(row_text(&tree, "backendInvocationId"), "invocation-fixture");
}

#[test]
fn launch_with_unverified_assignment_records_unverified() {
    use wefton_contracts::platform_tree_records::AssignmentStatus;
    for (status, reason) in [
        (AssignmentStatus::Unverified, "assignment_unverified"),
        (AssignmentStatus::Failed, "assignment_failed"),
        (AssignmentStatus::NotApplicable, "assignment_notapplicable"),
    ] {
        let store = Store::default();
        let transport = Transport {
            result: Ok("fresh".into()),
            calls: Mutex::new(vec![]),
        };
        let request = RuntimeOpenRequest {
            retained_backend: Some(retained_fixture::binding_with(status.clone())),
            ..request()
        };
        let (work, admitted, pins, obligation) = (work(), admitted(), pins(), obligation());
        let input = LaunchInputs {
            runtime_labels: &Default::default(),
            transport: &transport,
            plugins: &Plugins("v1"),
            request: &request,
            work: &work,
            admitted: &admitted,
            runtime_session_id: None,
            review_resume: false,
            expected_continuity: None,
            record_context: None,
            skill_ids: None,
            context_message: None,
            continuity: &pins,
            lock_store: &store,
            project_store: &store,
            obligations: std::slice::from_ref(&obligation),
            binding: &|_| Ok(None),
            forget_resume: &|_| Ok(()),
            gate: &|| Ok(()),
        };
        assert_eq!(
            launch(&input, &mut |_| Ok(true), &mut || Ok(())).unwrap(),
            "fresh"
        );
        let tree = run_row(&store, "owned-process-tree").expect("an owned process tree row");
        assert_eq!(row_text(&tree, "result"), "unverified", "{status:?}");
        assert_eq!(row_text(&tree, "reason"), reason, "{status:?}");
        let isolation = run_row(&store, "isolation").expect("an isolation row");
        assert_eq!(row_text(&isolation, "result"), "started", "{status:?}");
    }
}

#[test]
fn abandoned_launch_with_binding_records_tree_in_cleanup() {
    let store = Store::default();
    let transport = Transport {
        result: Ok("fresh".into()),
        calls: Mutex::new(vec![]),
    };
    let request = RuntimeOpenRequest {
        retained_backend: Some(retained_fixture::binding()),
        ..request()
    };
    let (work, admitted, pins, obligation) = (work(), admitted(), pins(), obligation());
    let gates = std::cell::Cell::new(0);
    let gate = || {
        gates.set(gates.get() + 1);
        if gates.get() > 1 {
            Err(failure(ErrorCode::Conflict, "agent_lock_lost"))
        } else {
            Ok(())
        }
    };
    let input = LaunchInputs {
        runtime_labels: &Default::default(),
        transport: &transport,
        plugins: &Plugins("v1"),
        request: &request,
        work: &work,
        admitted: &admitted,
        runtime_session_id: None,
        review_resume: false,
        expected_continuity: None,
        record_context: None,
        skill_ids: None,
        context_message: None,
        continuity: &pins,
        lock_store: &store,
        project_store: &store,
        obligations: std::slice::from_ref(&obligation),
        binding: &|_| Ok(None),
        forget_resume: &|_| Ok(()),
        gate: &gate,
    };
    launch(&input, &mut |_| Ok(true), &mut || Ok(())).unwrap_err();
    let cleanup = run_row(&store, "cleanup").expect("a cleanup row");
    assert_eq!(row_text(&cleanup, "treeId"), "tree-fixture");
    assert_eq!(row_text(&cleanup, "runtimeSessionId"), "fresh");
    assert_eq!(row_text(&cleanup, "phase"), "abandoned_launch");
}

#[test]
fn abandoned_launch_records_cleanup() {
    let store = Store::default();
    let transport = Transport {
        result: Ok("fresh".into()),
        calls: Mutex::new(vec![]),
    };
    let (request, work, admitted, pins, obligation) =
        (request(), work(), admitted(), pins(), obligation());
    let gates = std::cell::Cell::new(0);
    let gate = || {
        gates.set(gates.get() + 1);
        if gates.get() > 1 {
            Err(failure(ErrorCode::Conflict, "agent_lock_lost"))
        } else {
            Ok(())
        }
    };
    let input = LaunchInputs {
        runtime_labels: &Default::default(),
        transport: &transport,
        plugins: &Plugins("v1"),
        request: &request,
        work: &work,
        admitted: &admitted,
        runtime_session_id: None,
        review_resume: false,
        expected_continuity: None,
        record_context: None,
        skill_ids: None,
        context_message: None,
        continuity: &pins,
        lock_store: &store,
        project_store: &store,
        obligations: std::slice::from_ref(&obligation),
        binding: &|_| Ok(None),
        forget_resume: &|_| Ok(()),
        gate: &gate,
    };
    let error = launch(&input, &mut |_| Ok(true), &mut || Ok(())).unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    let cleanup = run_row(&store, "cleanup").expect("a cleanup row");
    assert_eq!(row_text(&cleanup, "phase"), "abandoned_launch");
    assert_eq!(row_text(&cleanup, "mode"), "cancel");
    assert_eq!(row_text(&cleanup, "result"), "verified_stopped");
    assert_eq!(row_text(&cleanup, "runtimeSessionId"), "fresh");
    assert_eq!(
        row_text(&run_row(&store, "isolation").unwrap(), "result"),
        "absent"
    );
}

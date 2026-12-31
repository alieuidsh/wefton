use super::super::attempt_map::{AttemptEntry, AttemptKey, AttemptState};
use super::*;
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;
use wefton_state_ports::store::{
    AdvisoryLock, DurableCommit, InsertRecord, LockOptions, StatePorts, StorePort, StoredRecord,
    VersionedPatch,
};

thread_local! {
    /// Run once, before the next write of a usage binding reaches the store:
    /// what another writer does in between.
    static BEFORE_WRITE: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = Default::default();
}

pub(super) fn budget_map_admission_hook(write: Box<dyn FnOnce()>) {
    BEFORE_WRITE.with(|hook| *hook.borrow_mut() = Some(write));
}

#[derive(Default)]
struct Store(Mutex<BTreeMap<(String, String), StoredRecord>>);
struct Lock;
impl AdvisoryLock for Lock {
    fn touch(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}
#[rustfmt::skip]
impl StorePort for Store {
    fn get(&self, c: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> { Ok(self.0.lock().unwrap().get(&(c.into(),id.into())).cloned()) }
    fn list(&self, c: &str, predicate: &dyn Fn(&StoredRecord) -> bool) -> Result<Vec<StoredRecord>, WeftonError> { Ok(self.0.lock().unwrap().iter().filter(|((name,_),row)| name == c && predicate(row)).map(|(_,row)| row.clone()).collect()) }
    fn insert(&self, c: &str, r: &InsertRecord) -> Result<DurableCommit<StoredRecord>, WeftonError> { let row = StoredRecord { id: r.id.clone(), version: 1, fields: r.fields.clone() }; let mut rows = self.0.lock().unwrap(); if rows.insert((c.into(),r.id.clone()),row.clone()).is_some() { return Err(unavailable("duplicate")); } Ok(DurableCommit { value: row }) }
    fn update(&self, c: &str, id: &str, version: Option<u64>, f: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>) -> Result<DurableCommit<StoredRecord>, WeftonError> { if c.contains("usage") && let Some(write) = BEFORE_WRITE.with(|hook| hook.borrow_mut().take()) { write(); } let mut rows = self.0.lock().unwrap(); let row = rows.get_mut(&(c.into(),id.into())).unwrap(); if version != Some(row.version) { return Err(WeftonError { code: wefton_foundation::core_error::ErrorCode::Conflict, message: "stale".into(), details: Default::default() }); }
        if let Some(new) = f(row)? { *row = new; } row.version += 1; Ok(DurableCommit { value: row.clone() }) }
    fn delete(&self, c: &str, id: &str, _: Option<u64>) -> Result<DurableCommit<bool>, WeftonError> { Ok(DurableCommit { value: self.0.lock().unwrap().remove(&(c.into(),id.into())).is_some() }) }
    fn update_many(&self, _: &str, _: &[VersionedPatch]) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> { panic!("unexpected") }
    fn prune(&self, _: &str, _: &dyn Fn(&StoredRecord) -> bool, _: bool) -> Result<Vec<String>, WeftonError> { panic!("unexpected") }
    fn archive_and_prune(&self, _: &str, _: &str, _: &dyn Fn(&StoredRecord) -> bool, _: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>) -> Result<DurableCommit<Vec<String>>, WeftonError> { panic!("unexpected") }
    fn acquire_file_lock(&self, _: &std::path::Path, _: &LockOptions) -> Result<Box<dyn AdvisoryLock>, WeftonError> { Ok(Box::new(Lock)) }
    fn commit_batch(&self, changes: &[wefton_state_ports::store::AuditedChange]) -> Result<DurableCommit<()>, WeftonError> { { let rows = self.0.lock().unwrap(); for change in changes { match change { wefton_state_ports::store::AuditedChange::Insert { collection, record } => { if rows.contains_key(&(collection.clone(),record.id.clone())) { return Err(unavailable("duplicate")); } }, wefton_state_ports::store::AuditedChange::Replace { collection, record } => { match rows.get(&(collection.clone(),record.id.clone())) { Some(row) if row.version == record.version => {}, _ => return Err(unavailable("conflict")) } }, _ => panic!("unexpected change") } } } for change in changes { match change { wefton_state_ports::store::AuditedChange::Insert { collection, record } => { self.insert(collection, record)?; }, wefton_state_ports::store::AuditedChange::Replace { collection, record } => { self.update(collection, &record.id, Some(record.version), &mut |row| { row.fields = record.fields.clone(); Ok(None) })?; }, _ => panic!("unexpected change") } } Ok(DurableCommit { value: () }) }
    fn commit_audited_at_head(&self, changes: &[wefton_state_ports::store::AuditedChange], obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<DurableCommit<()>, WeftonError> { self.commit_audited(changes, obligations) }
    fn commit_audited(&self, changes: &[wefton_state_ports::store::AuditedChange], _: &[wefton_state_ports::store::AuditObligation]) -> Result<DurableCommit<()>, WeftonError> { for change in changes { match change { wefton_state_ports::store::AuditedChange::Insert { collection, record } => { self.insert(collection, record)?; }, wefton_state_ports::store::AuditedChange::Replace { collection, record } => { self.update(collection, &record.id, Some(record.version), &mut |row| { row.fields = record.fields.clone(); Ok(None) })?; }, _ => panic!("unexpected change") } } Ok(DurableCommit { value: () }) }
}
struct Audit(
    Arc<dyn StatePorts>,
    Arc<Mutex<Vec<wefton_state_ports::audit::AuditRecord>>>,
);
#[rustfmt::skip]
impl wefton_state_ports::audit::AuditPort for Audit {
    fn append(&self, event: &wefton_state_ports::audit::SanitizedAuditEvent, callback: &mut dyn FnMut(u64)) -> Result<wefton_state_ports::audit::AuditRecord, WeftonError> { self.0.audit().append(event, callback) }
    fn verify(&self, options: &wefton_state_ports::audit::AuditVerifyOptions, callback: &mut dyn FnMut(u64)) -> Result<wefton_state_ports::audit::AuditVerification, WeftonError> { self.0.audit().verify(options, callback) }
    fn archive(&self, request: &wefton_state_ports::audit::AuditArchiveRequest, callback: &mut dyn FnMut(u64)) -> Result<wefton_state_ports::audit::AuditArchiveResult, WeftonError> { self.0.audit().archive(request, callback) }
    fn read_tail(&self, _: usize, _: &mut dyn FnMut(u64)) -> Result<Vec<wefton_state_ports::audit::AuditRecord>, WeftonError> { Ok(vec![]) }
    fn read_since(&self, _: u64, _: &mut dyn FnMut(u64)) -> Result<Vec<wefton_state_ports::audit::AuditRecord>, WeftonError> { Ok(self.1.lock().unwrap().clone()) }
}
struct State {
    base: Arc<dyn StatePorts>,
    store: Arc<Store>,
    audit: Audit,
}
impl StatePorts for State {
    fn store(&self) -> &dyn StorePort {
        self.store.as_ref()
    }
    fn project_store(&self, _: &str) -> Result<&dyn StorePort, WeftonError> {
        Ok(self.store.as_ref())
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        &self.audit
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        self.base.filesystem()
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self.base.credentials()
    }
}
struct Evidence;
impl Completeness for Evidence {
    fn complete(&self, _: &str, _: &str) -> Result<bool, WeftonError> {
        Ok(true)
    }
}
impl super::super::attempt_reconcile::ReconcileSource for Evidence {
    fn ensure_available(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn evidence(&self, entry: &AttemptEntry) -> Result<OwnerEvidence, WeftonError> {
        Ok(OwnerEvidence {
            entry: entry.clone(),
            reconciliation: false,
        })
    }
    fn current_epoch(&self, _: &str, _: &str) -> Result<u64, WeftonError> {
        Ok(0)
    }
}
impl Source for Evidence {
    fn owner(&self, request: &TurnReservationRequest) -> Result<OwnerEvidence, WeftonError> {
        Ok(OwnerEvidence {
            entry: AttemptEntry {
                key: AttemptKey {
                    project: request.project_id.clone(),
                    runtime: request.runtime_plugin_id.clone(),
                    agent: request.agent_id.clone(),
                    message: request.message_id.clone(),
                    attempt: request.attempt,
                },
                work: super::super::attempt_map::test_work(
                    &request.project_id,
                    &request.runtime_plugin_id,
                    &request.agent_id,
                    &request.message_id,
                    "work-1",
                ),
                state: AttemptState::New,
                reconciled: false,
                epoch: 0,
                window_end: None,
            },
            reconciliation: false,
        })
    }
    fn audit(&self) -> Result<AuditInputs, WeftonError> {
        Ok(AuditInputs {
            barrier: std::env::current_dir().unwrap().join("virtual/audit.lock"),
            budget: AuditRelayBudget {
                max_clear_attempts: 3,
                max_rows: 10,
                max_steps: 100,
                max_elapsed: Duration::from_secs(1),
                rows_used: 0,
                steps_used: 0,
                cleared: 0,
                last_elapsed: Duration::ZERO,
            },
            elapsed: Box::new(|| Duration::ZERO),
        })
    }
}
#[test]
fn real_map_and_ledger_replay_one_durable_reservation() {
    let (mut ledger, _, _, _) = budget_fakes::fixture(budget_fakes::agents(vec![], None));
    let store = Arc::new(Store::default());
    ledger._state = Arc::new(State {
        base: ledger._state.clone(),
        store: store.clone(),
        audit: Audit(ledger._state.clone(), Arc::new(Mutex::new(vec![]))),
    });
    let request = TurnReservationRequest {
        project_id: "p".into(),
        runtime_plugin_id: "runtime.r".into(),
        agent_id: "a".into(),
        message_id: "m".into(),
        attempt: 1,
        now: UNIX_EPOCH + Duration::from_secs(1_794_873_600),
    };
    let limits = BudgetLimits {
        runtimes: BTreeMap::new(),
        default: None,
        on_exceed: super::super::BudgetOnExceed::Hold,
    };
    let first = admit(&ledger, &request, &limits, "agent:a", &Evidence).unwrap();
    let replay = admit(&ledger, &request, &limits, "agent:a", &Evidence).unwrap();
    assert!(first.ok && replay.ok);
    assert_eq!(first.reservation_id, replay.reservation_id);
    let rows = store.0.lock().unwrap();
    assert_eq!(
        rows.keys()
            .filter(|(c, _)| c == "budget-attempt-map")
            .count(),
        1
    );
    assert_eq!(
        rows.keys()
            .filter(|(c, _)| c == "budget_reservations")
            .count(),
        1
    );
}

#[test]
#[rustfmt::skip]
fn held_admission_uses_existing_binding_and_replays_unlimited_budget() {
    use wefton_state_ports::store::project_lock::ProjectLock;
    let (mut ledger, _, _, _) = budget_fakes::fixture(budget_fakes::agents(vec![], None));
    let store = Arc::new(Store::default()); ledger._state = Arc::new(State { base: ledger._state.clone(), store: store.clone(), audit: Audit(ledger._state.clone(), Arc::new(Mutex::new(vec![]))) });
    let request = TurnReservationRequest { project_id: "p".into(), runtime_plugin_id: "runtime.r".into(), agent_id: "a".into(), message_id: "m".into(), attempt: 1, now: UNIX_EPOCH + Duration::from_secs(1_794_873_600) };
    let limits = BudgetLimits { runtimes: BTreeMap::new(), default: None, on_exceed: super::super::BudgetOnExceed::Hold };
    let lock = ProjectLock::acquire(store.as_ref(), "p").unwrap();
    let held = wefton_foundation::redact::held_value_registry(); let mut relay = || Ok(());
    let mut notice = FullNotice { actor: "agent:a", after_seq: 0, held: &held, relay: &mut relay };
    attempt_store::write_binding_with_held_lock(&lock, store.as_ref(), &Evidence.owner(&request).unwrap(), &mut notice).unwrap();
    let first = admit_with_held_lock(&ledger, &request, &limits, "agent:a", &lock, &Evidence, Evidence.audit().unwrap()).unwrap();
    let replay = admit_with_held_lock(&ledger, &request, &limits, "agent:a", &lock, &Evidence, Evidence.audit().unwrap()).unwrap();
    assert!(first.ok && replay.ok); assert_eq!(first.reservation_id, replay.reservation_id);
    assert_eq!(store.0.lock().unwrap().keys().filter(|(c, _)| c == "budget_reservations").count(), 1);
    lock.release().unwrap();
}

#[path = "../../../../feature-ports/tests/it/support/admission_token.rs"]
mod admission_token;
#[allow(dead_code, unused_imports)]
#[path = "../../../../lifecycle/tests/it/u_c4_n01_og_lifecycle_support/mod.rs"]
mod ports;

struct Policy(Arc<Mutex<JsonValue>>);
#[rustfmt::skip]
impl wefton_feature_ports::projects::ProjectService for Policy {
    fn projects(&self) -> Result<Vec<wefton_feature_ports::projects::ProjectRecord>, WeftonError> { panic!("unexpected") }
    fn worktrees(&self, _: &str) -> Result<Vec<wefton_feature_ports::projects::WorktreeRecord>, WeftonError> { panic!("unexpected") }
    fn select_environment(&self, _: &str) -> Result<wefton_feature_ports::projects::EnvironmentSelection, WeftonError> { panic!("unexpected") }
    fn set_sandbox(&self, _: &wefton_feature_ports::projects::SandboxSetRequest, _: Option<&mut wefton_feature_ports::projects::SandboxMutation>) -> Result<wefton_feature_ports::projects::ProjectSandbox, WeftonError> { panic!("unexpected") }
    fn active_worktree_count(&self, _: &str) -> Result<usize, WeftonError> { panic!("unexpected") }
    fn open_project(&self, _: &str, _: Option<&str>, _: Option<JsonValue>, _: &str) -> Result<wefton_feature_ports::projects::ProjectRecord, WeftonError> { panic!("unexpected") }
    fn get_project(&self, _: &str) -> Result<wefton_feature_ports::projects::ProjectRecord, WeftonError> { panic!("unexpected") }
    fn effective_project_limits(&self, _: &str) -> Result<JsonValue, WeftonError> { Ok(self.0.lock().unwrap().clone()) }
}
#[test]
#[rustfmt::skip]
fn production_admission_checks_recovery_before_binding() {
    use wefton_feature_ports::compose::{BoundService, ServiceSlot, bind_service, open_service_graph, service_graph, service_handles};
    use wefton_feature_ports::usage::{PreTurnAdmission, UsageService};
    let (mut ledger, _, _, _) = budget_fakes::fixture(budget_fakes::agents(vec![], None));
    let store = Arc::new(Store::default()); let state = Arc::new(State { base: ledger._state.clone(), store: store.clone(), audit: Audit(ledger._state.clone(), Arc::new(Mutex::new(vec![]))) });
    ledger._state = state.clone(); let mut graph = service_graph(2).unwrap(); let handles = Arc::new(service_handles(&graph)); let other = ports::graph_fixtures::owner();
    for (slot, service) in ports::graph_fixtures::bindings(&other) { if slot != ServiceSlot::Projects { bind_service(&handles, service).unwrap(); } }
    let policy = Arc::new(Mutex::new(JsonValue::Object(BTreeMap::new()))); bind_service(&handles, BoundService::Projects(Arc::new(Policy(policy.clone())))).unwrap(); open_service_graph(&mut graph, &ports::graph_fixtures::deadline()).unwrap();
    let reads = Arc::new(crate::read_state::read_state(state.clone())); let health = Arc::new(crate::health::health_episodes(state.clone(), handles.clone()));
    let query = Arc::new(crate::read_query::read_query(handles.clone(), Arc::new(ports::RecordingExecution::default()), reads.clone(), health));
    let report = Arc::new(crate::report_service::report_service(state.clone(), handles.clone(), handles.clone(), handles.clone(), Arc::new(crate::accounting::receipt_store(state.clone())), Arc::new(ledger), query));
    let mut pacing = crate::pacing_compose::pacing_compose(state.clone(), handles.clone(), handles.clone(), handles, reads.clone(), reads, report); crate::pacing_compose::test_audit_owner(&mut pacing, Arc::new(ports::RecordingClock::default()), std::env::current_dir().unwrap().join("virtual/admission-audit.lock"));
    let request = wefton_feature_ports::usage::TurnReservationRequest { project_id: "p".into(), runtime_plugin_id: "runtime.r".into(), agent_id: "a1".into(), message_id: "m1".into(), attempt: 1, now: UNIX_EPOCH + Duration::from_secs(1_794_873_600) };
    let lock = wefton_state_ports::store::project_lock::ProjectLock::acquire(store.as_ref(), "p").unwrap(); let token = admission_token::token("p", "agent:a");
    assert!(matches!(pacing.admit_turn(&request, "agent:a", &wefton_contracts::model_ids::SeatPool::new(&request.runtime_plugin_id, None, None, None), false, &token, &lock), Ok(PreTurnAdmission::Budget(value)) if value.ok));
    let mut next = request.clone(); next.attempt = 2; assert!(matches!(pacing.admit_turn(&next, "agent:a", &wefton_contracts::model_ids::SeatPool::new(&next.runtime_plugin_id, None, None, None), true, &token, &lock), Ok(PreTurnAdmission::Budget(value)) if value.ok));
    next.attempt = 3; let check = || pacing.admit_turn(&next, "agent:a", &wefton_contracts::model_ids::SeatPool::new(&next.runtime_plugin_id, None, None, None), true, &token, &lock);
    let key = ("budget-attempt-map".to_owned(), attempt_store::id(&AttemptKey { project: "p".into(), runtime: "runtime.r".into(), agent: "a1".into(), message: "m1".into(), attempt: 1 }).unwrap());
    let mut entry = attempt_store::decode(store.0.lock().unwrap().get(&key).unwrap()).unwrap(); entry.epoch = 0; entry.work.owner_epoch = 0; entry.state = AttemptState::Unknown; entry.reconciled = true;
    store.0.lock().unwrap().get_mut(&key).unwrap().fields = attempt_store::encode(&entry).unwrap();
    assert_eq!(check().unwrap_err().details.get("reason"), Some(&JsonValue::String("recovery_incomplete".into())));
    entry.state = AttemptState::Settled; entry.reconciled = false; store.0.lock().unwrap().get_mut(&key).unwrap().fields = attempt_store::encode(&entry).unwrap();
    assert_eq!(check().unwrap_err().details.get("reason"), Some(&JsonValue::String("recovery_incomplete".into())));
    entry.reconciled = true; store.0.lock().unwrap().get_mut(&key).unwrap().fields = attempt_store::encode(&entry).unwrap(); assert!(matches!(check(), Ok(PreTurnAdmission::Budget(value)) if value.ok));
    *policy.lock().unwrap() = JsonValue::Object(BTreeMap::from([("budget".into(), JsonValue::Object(BTreeMap::from([("default".into(), JsonValue::Object(BTreeMap::from([("max_turns".into(), JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(3)))])))])))]));
    next.attempt = 4; let error = pacing.admit_turn(&next, "agent:a", &wefton_contracts::model_ids::SeatPool::new(&next.runtime_plugin_id, None, None, None), true, &token, &lock).unwrap_err(); assert_eq!(error.details.get("reason"), Some(&JsonValue::String("budget_limit_reached".into()))); assert_eq!(error.details.get("notice_pending"), Some(&JsonValue::Bool(true)));
    let failed_key = ("budget-attempt-map".to_owned(), attempt_store::id(&AttemptKey { project: "p".into(), runtime: "runtime.r".into(), agent: "a1".into(), message: "m1".into(), attempt: 4 }).unwrap());
    let failed = attempt_store::decode(store.0.lock().unwrap().get(&failed_key).unwrap()).unwrap();
    assert_eq!(failed.state, AttemptState::NotSent); assert!(failed.reconciled);
    let replay = pacing.admit_turn(&next, "agent:a", &wefton_contracts::model_ids::SeatPool::new(&next.runtime_plugin_id, None, None, None), true, &token, &lock).unwrap_err();
    assert_eq!(replay.details.get("reason"), Some(&JsonValue::String("budget_attempt_evidence_changed".into())));
    assert_eq!(store.0.lock().unwrap().keys().filter(|(c, _)| c == "budget_reservations").count(), 4); lock.release().unwrap();
}

struct QuotaIsolation(std::sync::atomic::AtomicUsize);
#[rustfmt::skip]
impl wefton_feature_ports::isolation::IsolationService for QuotaIsolation {
    fn authorize_launch(&self, _: &wefton_contracts::platform_records::BackendSpawnRequest) -> Result<wefton_feature_ports::isolation::AuthorizedLaunch, WeftonError> { Err(unavailable("unused")) }
    fn prepare_mount(&self, _: &wefton_feature_ports::isolation::MountPlan) -> Result<wefton_feature_ports::isolation::MountPlan, WeftonError> { Err(unavailable("unused")) }
    fn credential_context(&self, _: &str) -> Result<wefton_contracts::usage_records::UsageLaunchContext, WeftonError> { Err(unavailable("unused")) }
    fn egress_plan(&self, _: &str) -> Result<wefton_feature_ports::isolation::EgressPlan, WeftonError> { Err(unavailable("unused")) }
    fn launch_context(&self, _: &str) -> Result<wefton_contracts::usage_records::UsageLaunchContext, WeftonError> { self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst); Ok(wefton_contracts::usage_records::UsageLaunchContext { effective_os_identity: "user".into(), launch_context_ref: "context".into(), credential_reference: None, access_requirements: vec![] }) }
}

#[test]
#[rustfmt::skip]
fn saved_quota_unknown_exhaustion_stale_and_recorded_429() {
    use wefton_feature_ports::compose::{BoundService, ServiceSlot, bind_service, open_service_graph, service_graph, service_handles};
    use wefton_feature_ports::usage::UsageService;
    use wefton_contracts::usage_records::{UsageBinding, QuotaIdentity, ReadingCompleteness, ResetSemantics, MeasurementBasis};
    use wefton_usage_rules::read_parse::{NormalizedRead, NormalizedWindow};
    let (mut ledger, _, _, _) = budget_fakes::fixture(budget_fakes::agents(vec![], None));
    let store = Arc::new(Store::default());
    let events = Arc::new(Mutex::new(vec![]));
    let state = Arc::new(State { base: ledger._state.clone(), store: store.clone(), audit: Audit(ledger._state.clone(), events.clone()) });
    ledger._state = state.clone();
    let now = UNIX_EPOCH + Duration::from_secs(1_794_873_600);
    let binding = UsageBinding { project_id: "p".into(), runtime_or_route_id: "meta.muse".into(), opaque_source_binding: "source".into(), pool_model_associations: vec![], selected_at: now, assigned_at: None, statuses: BTreeMap::new(), agent_id: Some("a1".into()), current_turn: None, latest_admitted_turn_start: None, configured: true };
    let mut graph = service_graph(2).unwrap(); let handles = Arc::new(service_handles(&graph)); let other = ports::graph_fixtures::owner();
    for (slot, service) in ports::graph_fixtures::bindings(&other) { if slot != ServiceSlot::Projects && slot != ServiceSlot::Agents { bind_service(&handles, service).unwrap(); } }
    bind_service(&handles, BoundService::Projects(Arc::new(Policy(Arc::new(Mutex::new(JsonValue::Object(BTreeMap::new()))))))).unwrap();
    let mut other_binding = binding.clone(); other_binding.agent_id = Some("a2".into()); other_binding.opaque_source_binding = "source-2".into();
    bind_service(&handles, BoundService::Agents(Arc::new(budget_fakes::agents(vec![binding.clone(), other_binding], None)))).unwrap();
    open_service_graph(&mut graph, &ports::graph_fixtures::deadline()).unwrap();
    let reads = Arc::new(crate::read_state::read_state(state.clone())); let health = Arc::new(crate::health::health_episodes(state.clone(), handles.clone()));
    let isolation = Arc::new(QuotaIsolation(std::sync::atomic::AtomicUsize::new(0)));
    let query = Arc::new(crate::read_query::read_query(isolation.clone(), Arc::new(ports::RecordingExecution::default()), reads.clone(), health));
    let report = Arc::new(crate::report_service::report_service(state.clone(), handles.clone(), handles.clone(), handles.clone(), Arc::new(crate::accounting::receipt_store(state.clone())), Arc::new(ledger), query));
    let mut pacing = crate::pacing_compose::pacing_compose(state.clone(), handles.clone(), handles.clone(), handles, reads.clone(), reads.clone(), report);
    crate::pacing_compose::test_audit_owner(&mut pacing, Arc::new(ports::RecordingClock::default()), std::env::current_dir().unwrap().join("virtual/quota-audit.lock"));
    let check = |at| pacing.quota_before_turn("p", "agent:a1", &wefton_contracts::model_ids::SeatPool::new("meta.muse", None, None, None), false, at);
    assert_eq!(check(now).unwrap(), None);
    let q = QuotaIdentity { project_id: "p".into(), runtime_or_route_id: "meta.muse".into(), opaque_source_id: "source".into(), pool: "subscription".into(), window: "weekly".into(), model_scope: None };
    let mut read = NormalizedRead { windows: vec![NormalizedWindow { quota: q, used_percent: Some(100.0), remaining_percent: Some(0.0), reset_at_utc: Some(now + Duration::from_secs(7200)), reset_semantics: ResetSemantics::FixedReset, basis: MeasurementBasis::Measured }], completeness: ReadingCompleteness::Unknown, missing: vec![], reason: None, stage: None };
    crate::read_state::record_read(&reads, &binding, &read, now).unwrap();
    assert_eq!(check(now).unwrap(), None);
    read.completeness = ReadingCompleteness::Complete;
    let mut stale_read = read.clone(); stale_read.windows[0].quota.window = "short".into();
    crate::read_state::record_read(&reads, &binding, &stale_read, now - Duration::from_secs(3600)).unwrap();
    crate::read_state::record_read(&reads, &binding, &read, now).unwrap();
    assert!(check(now).unwrap().is_some()); assert!(check(now).unwrap().is_some());
    assert_eq!(isolation.0.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert_eq!(pacing.quota_before_turn("p", "agent:a2", &wefton_contracts::model_ids::SeatPool::new("meta.muse", None, None, None), false, now).unwrap(), None);
    assert_eq!(store.0.lock().unwrap().keys().filter(|(collection, _)| collection == "usage-blocked").count(), 1);
    assert_eq!(check(now + Duration::from_secs(3600)).unwrap(), None);
    assert_eq!(isolation.0.load(std::sync::atomic::Ordering::SeqCst), 1);
    let data = JsonValue::Object(BTreeMap::from([("projectId".into(), JsonValue::String("p".into())), ("runtime".into(), JsonValue::String("meta.muse".into())), ("agentId".into(), JsonValue::String("a1".into())), ("pool".into(), JsonValue::String("subscription".into())), ("resets_at".into(), JsonValue::String("2026-11-17T02:00:00.000Z".into()))]));
    events.lock().unwrap().push(wefton_state_ports::audit::AuditRecord { seq: 1, ts: now, actor: "agent:a1".into(), action: "runtime.quota_exhausted".into(), scope: JsonValue::Null, correlation_id: JsonValue::Null, data, prev_hash: String::new(), hash: String::new(), raw: JsonValue::Null });
    let event_hold = check(now).unwrap().unwrap(); assert_eq!(event_hold.window, "unknown");
    assert!(check(now).unwrap().is_some());
    assert_eq!(store.0.lock().unwrap().keys().filter(|(collection, _)| collection == "usage-blocked").count(), 2);
    assert!(pacing.quota_before_turn("p", "agent:a2", &wefton_contracts::model_ids::SeatPool::new("meta.muse", None, Some("other-model"), None), false, now).unwrap().is_some());
    assert!(pacing.quota_before_turn("other-project", "agent:a2", &wefton_contracts::model_ids::SeatPool::new("meta.muse", None, None, None), false, now).unwrap().is_some());
    assert_eq!(pacing.quota_before_turn("p", "agent:a2", &wefton_contracts::model_ids::SeatPool::new("other-runtime", None, None, None), false, now).unwrap(), None);
    assert_eq!(store.0.lock().unwrap().keys().filter(|(collection, _)| collection == "usage-blocked").count(), 2);
    assert_eq!(check(now + Duration::from_secs(86400)).unwrap(), None);
}

#[test]
#[rustfmt::skip]
fn settled_binding_survives_reset_and_next_admission() {
    use wefton_state_ports::store::project_lock::ProjectLock;
    let (mut ledger, _, _, audit) = budget_fakes::fixture(budget_fakes::agents(vec![budget_fakes::binding("runtime.r")], None));
    let store = Arc::new(Store::default());
    ledger._state = Arc::new(State { base: ledger._state.clone(), store: store.clone(), audit: Audit(ledger._state.clone(), Arc::new(Mutex::new(vec![]))) });
    let mut request = TurnReservationRequest { project_id: "p".into(), runtime_plugin_id: "runtime.r".into(), agent_id: "a".into(), message_id: "m".into(), attempt: 1, now: UNIX_EPOCH + Duration::from_secs(1_794_873_600) };
    let limits = BudgetLimits { runtimes: BTreeMap::new(), default: None, on_exceed: super::super::BudgetOnExceed::Hold };
    let lock = ProjectLock::acquire(store.as_ref(), "p").unwrap();
    let held = wefton_foundation::redact::held_value_registry();
    let mut relay = || Ok(());
    let mut notice = FullNotice { actor: "agent:a", after_seq: 0, held: &held, relay: &mut relay };
    let proof = Evidence.owner(&request).unwrap();
    attempt_store::write_binding_with_held_lock(&lock, store.as_ref(), &proof, &mut notice).unwrap();
    assert!(admit_with_held_lock(&ledger, &request, &limits, "agent:a", &lock, &Evidence, Evidence.audit().unwrap()).unwrap().ok);
    let mut accepted = proof.entry.clone(); accepted.state = AttemptState::Accepted;
    attempt_store::write_binding_with_held_lock(&lock, store.as_ref(), &OwnerEvidence { entry: accepted.clone(), reconciliation: false }, &mut notice).unwrap();
    accepted.state = AttemptState::Settled; accepted.reconciled = true;
    attempt_store::write_binding_with_held_lock(&lock, store.as_ref(), &OwnerEvidence { entry: accepted, reconciliation: true }, &mut notice).unwrap();
    let before = attempt_store::recover_binding_with_held_lock(&lock, store.as_ref(), &proof.entry.key).unwrap().unwrap();
    super::super::reset_budget_with_held_lock(&ledger, "p", "runtime.r", "human:x", request.now, &lock).unwrap();
    assert_eq!(attempt_store::recover_binding_with_held_lock(&lock, store.as_ref(), &proof.entry.key).unwrap(), Some(before));
    let admitted = super::super::attempt_map::AttemptKey { project: "p".into(), runtime: "runtime.r".into(), agent: "a".into(), message: "m".into(), attempt: 1 };
    let recovery = super::super::attempt_reconcile::require_complete_held(&lock, store.as_ref(), "p", "runtime.r", 1, &admitted).unwrap();
    request.message_id = "m2".into();
    attempt_store::write_binding_with_held_lock(&lock, store.as_ref(), &Evidence.owner(&request).unwrap(), &mut notice).unwrap();
    assert!(admit_with_held_lock(&ledger, &request, &limits, "agent:a", &lock, &recovery, Evidence.audit().unwrap()).unwrap().ok);
    let records = audit.records(); assert_eq!(records.len(), 1); assert_eq!(records[0].action, "budget.reset");
    lock.release().unwrap();
}

#[test]
#[rustfmt::skip]
fn actual_admit_turn_after_settled_reset_preserves_history() {
    use wefton_feature_ports::compose::{BoundService, ServiceSlot, bind_service, open_service_graph, service_graph, service_handles};
    use wefton_feature_ports::usage::{UsageService, __mint_from_session_grant};
    use wefton_state_ports::store::project_lock::ProjectLock;
    let (mut ledger, _, _, audit) = budget_fakes::fixture(budget_fakes::agents(vec![budget_fakes::binding("runtime.r")], None));
    let store = Arc::new(Store::default());
    let state = Arc::new(State { base: ledger._state.clone(), store: store.clone(), audit: Audit(ledger._state.clone(), Arc::new(Mutex::new(vec![]))) });
    ledger._state = state.clone();
    let mut graph = service_graph(2).unwrap(); let handles = Arc::new(service_handles(&graph)); let other = ports::graph_fixtures::owner();
    for (slot, service) in ports::graph_fixtures::bindings(&other) { if slot != ServiceSlot::Projects && slot != ServiceSlot::Agents { bind_service(&handles, service).unwrap(); } }
    bind_service(&handles, BoundService::Projects(Arc::new(Policy(Arc::new(Mutex::new(JsonValue::Object(BTreeMap::new()))))))).unwrap();
    bind_service(&handles, BoundService::Agents(Arc::new(budget_fakes::agents(vec![budget_fakes::binding("runtime.r")], None)))).unwrap();
    open_service_graph(&mut graph, &ports::graph_fixtures::deadline()).unwrap();
    let reads = Arc::new(crate::read_state::read_state(state.clone())); let health = Arc::new(crate::health::health_episodes(state.clone(), handles.clone()));
    let query = Arc::new(crate::read_query::read_query(Arc::new(QuotaIsolation(std::sync::atomic::AtomicUsize::new(0))), Arc::new(ports::RecordingExecution::default()), reads.clone(), health));
    let report = Arc::new(crate::report_service::report_service(state.clone(), handles.clone(), handles.clone(), handles.clone(), Arc::new(crate::accounting::receipt_store(state.clone())), Arc::new(ledger.clone()), query));
    let mut pacing = crate::pacing_compose::pacing_compose(state.clone(), handles.clone(), handles.clone(), handles, reads.clone(), reads, report);
    crate::pacing_compose::test_audit_owner(&mut pacing, Arc::new(ports::RecordingClock::default()), std::env::current_dir().unwrap().join("virtual/reset-audit.lock"));
    let mut request = wefton_feature_ports::usage::TurnReservationRequest { project_id: "p".into(), runtime_plugin_id: "runtime.r".into(), agent_id: "a".into(), message_id: "m".into(), attempt: 1, now: UNIX_EPOCH + Duration::from_secs(1_794_873_600) };
    let mut work = super::super::attempt_map::test_work("p", "runtime.r", "a", "m", "work-1");
    let lock = ProjectLock::acquire(store.as_ref(), "p").unwrap();
    let token = __mint_from_session_grant("p", "agent:a", &work);
    assert!(matches!(pacing.admit_turn(&request, "agent:a", &wefton_contracts::model_ids::SeatPool::new(&request.runtime_plugin_id, None, None, None), true, &token, &lock).unwrap(), wefton_feature_ports::usage::PreTurnAdmission::Budget(_)));
    let key = AttemptKey { project: "p".into(), runtime: "runtime.r".into(), agent: "a".into(), message: "m".into(), attempt: 1 };
    let mut entry = attempt_store::recover_binding_with_held_lock(&lock, store.as_ref(), &key).unwrap().unwrap();
    let held = wefton_foundation::redact::held_value_registry(); let mut relay = || Ok(()); let mut notice = FullNotice { actor: "agent:a", after_seq: 0, held: &held, relay: &mut relay };
    entry.state = AttemptState::Unknown;
    attempt_store::write_binding_with_held_lock(&lock, store.as_ref(), &OwnerEvidence { entry: entry.clone(), reconciliation: false }, &mut notice).unwrap();
    let snapshot = store.0.lock().unwrap().clone();
    let refused = super::super::reset_budget_with_held_lock(&ledger, "p", "runtime.r", "human:x", request.now, &lock).unwrap_err();
    assert_eq!(refused.details.get("reason"), Some(&JsonValue::String("budget_reset_unresolved_attempts".into())));
    assert_eq!(refused.details.get("attempt_ids"), Some(&JsonValue::Array(vec![JsonValue::String("work-1".into())])));
    assert_eq!(*store.0.lock().unwrap(), snapshot); assert!(audit.records().is_empty());
    entry.state = AttemptState::Settled; entry.reconciled = true;
    attempt_store::write_binding_with_held_lock(&lock, store.as_ref(), &OwnerEvidence { entry: entry.clone(), reconciliation: true }, &mut notice).unwrap();
    super::super::reset_budget_with_held_lock(&ledger, "p", "runtime.r", "human:x", request.now, &lock).unwrap();
    assert_eq!(attempt_store::recover_binding_with_held_lock(&lock, store.as_ref(), &key).unwrap(), Some(entry));
    request.message_id = "m2".into(); work.request_message_ids = vec!["m2".into()]; work.attempt_id = "work-2".into(); work.owner_epoch += 1;
    let token = __mint_from_session_grant("p", "agent:a", &work);
    let result = pacing.admit_turn(&request, "agent:a", &wefton_contracts::model_ids::SeatPool::new(&request.runtime_plugin_id, None, None, None), true, &token, &lock).unwrap();
    assert!(matches!(result, wefton_feature_ports::usage::PreTurnAdmission::Budget(ref reservation) if reservation.ok));
    let records = audit.records(); assert_eq!(records.len(), 1);
    let JsonValue::Object(data) = &records[0].data else { panic!("audit data") };
    assert_eq!(data.get("bindings_kept"), Some(&JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1))));
    assert_eq!(data.get("unresolved"), Some(&JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(0))));
    lock.release().unwrap();
}

#[test]
fn failed_usage_launch_retains_safe_cause_in_attempt_history() {
    use wefton_feature_ports::usage_reading::UsageRead;
    struct Refused;
    impl wefton_isolation::usage_source::UsageSourcePort for Refused {
        fn launch(
            &self,
            _: &wefton_contracts::usage_records::UsageLaunchContext,
            _: &wefton_isolation::usage_source::UsageSourceCommand<'_>,
            _: Option<&str>,
            _: Duration,
        ) -> Result<String, WeftonError> {
            Err(WeftonError {
                code: wefton_foundation::core_error::ErrorCode::Conflict,
                message: "private".into(),
                details: [
                    ("usage_phase".into(), JsonValue::String("close".into())),
                    (
                        "reason".into(),
                        JsonValue::String("oneshot_job_not_empty".into()),
                    ),
                    ("path".into(), JsonValue::String("private".into())),
                ]
                .into(),
            })
        }
    }
    let (ledger, _, _, _) = budget_fakes::fixture(budget_fakes::agents(vec![], None));
    let store = Arc::new(Store::default());
    let state = Arc::new(State {
        base: ledger._state.clone(),
        store: store.clone(),
        audit: Audit(ledger._state.clone(), Arc::new(Mutex::new(vec![]))),
    });
    let now = UNIX_EPOCH + Duration::from_secs(1_794_000_000);
    let binding = wefton_contracts::usage_records::UsageBinding {
        project_id: "p".into(),
        runtime_or_route_id: "meta.muse".into(),
        opaque_source_binding: "source".into(),
        pool_model_associations: vec![],
        selected_at: now,
        assigned_at: None,
        statuses: BTreeMap::new(),
        agent_id: Some("a1".into()),
        current_turn: None,
        latest_admitted_turn_start: None,
        configured: true,
    };
    let reads = Arc::new(crate::read_state::read_state(state.clone()));
    let agents = Arc::new(budget_fakes::agents(vec![binding.clone()], None));
    let health = Arc::new(crate::health::health_episodes(state, agents));
    let mut query = crate::read_query::read_query(
        Arc::new(QuotaIsolation(std::sync::atomic::AtomicUsize::new(0))),
        Arc::new(ports::RecordingExecution::default()),
        reads.clone(),
        health,
    )
    .with_test_source(Arc::new(Refused));
    query.authorize = Some(Arc::new(|_| None));
    let family = wefton_usage_rules::read_parse::select_family(
        &wefton_usage_rules::read_parse::source_families().unwrap(),
        "meta.muse",
    )
    .unwrap();
    let error = crate::read_query::collect_binding(&query, &binding, &family, now).unwrap_err();
    assert!(!format!("{error:?}").contains("private"));
    let attempt = reads.snapshot(&binding).unwrap().health.latest_attempt;
    assert_eq!(
        attempt.reason.as_deref(),
        Some("read_failure:close:oneshot_job_not_empty")
    );
    assert_eq!(
        attempt.status,
        wefton_contracts::usage_records::ReadAttemptStatus::Failed
    );
}

struct PositiveUsageSource(&'static str);
impl wefton_isolation::usage_source::UsageSourcePort for PositiveUsageSource {
    fn launch(
        &self,
        _: &wefton_contracts::usage_records::UsageLaunchContext,
        _: &wefton_isolation::usage_source::UsageSourceCommand<'_>,
        _: Option<&str>,
        _: Duration,
    ) -> Result<String, WeftonError> {
        Ok(self.0.into())
    }
}

#[test]
#[rustfmt::skip]
fn collect_binding_positive_read_clears_quota_hold() {
    use crate::runtime_holds::{self, HoldKind, RuntimeHold};
    let (ledger, _, _, _) = budget_fakes::fixture(budget_fakes::agents(vec![], None));
    let store = Arc::new(Store::default());
    let state = Arc::new(State { base: ledger._state.clone(), store: store.clone(), audit: Audit(ledger._state.clone(), Arc::new(Mutex::new(vec![]))) });
    let now = UNIX_EPOCH + Duration::from_secs(1_794_000_000);
    let binding = wefton_contracts::usage_records::UsageBinding { project_id: "p".into(), runtime_or_route_id: "meta.muse".into(), opaque_source_binding: "source".into(), pool_model_associations: vec![], selected_at: now, assigned_at: None, statuses: BTreeMap::new(), agent_id: Some("a1".into()), current_turn: None, latest_admitted_turn_start: None, configured: true };
    let ms = now.duration_since(UNIX_EPOCH).unwrap().as_millis() as u64;
    runtime_holds::set(store.as_ref(), RuntimeHold { key: runtime_holds::HoldKey::new("meta.muse", "default").unwrap(), set_at: ms - 1, reason: "quota".into(), kind: HoldKind::Quota { reset_at: None }, notice_sent: false }, "system", &mut || Ok(())).unwrap();
    let reads = Arc::new(crate::read_state::read_state(state.clone()));
    let agents = Arc::new(budget_fakes::agents(vec![binding.clone()], None));
    let health = Arc::new(crate::health::health_episodes(state, agents));
    let clear_store = store.clone();
    let clear = Arc::new(move |key: &wefton_contracts::model_ids::SeatPool, observed: std::time::SystemTime| {
        let ms = observed.duration_since(UNIX_EPOCH).unwrap().as_millis() as u64;
        runtime_holds::clear_after_reading(clear_store.as_ref(), key, ms, &mut || Ok(()))?;
        Ok(())
    });
    let mut query = crate::read_query::read_query(Arc::new(QuotaIsolation(std::sync::atomic::AtomicUsize::new(0))), Arc::new(ports::RecordingExecution::default()), reads, health).with_hold_clear(Arc::new(Policy(Arc::new(Mutex::new(JsonValue::Object(BTreeMap::new()))))),clear);
    let family = wefton_usage_rules::read_parse::select_family(&wefton_usage_rules::read_parse::source_families().unwrap(), "meta.muse").unwrap();
    let partial = PositiveUsageSource(r#"{"allowance":{"window":{"usedPercent":10,"resetsAtMs":1800000000000}}}"#);
    let full = PositiveUsageSource(r#"{"allowance":{"window":{"usedPercent":10,"resetsAtMs":1800000000000},"weekly":{"usedPercent":5,"resetsAtMs":1794500000000}}}"#);
    query.authorize = Some(Arc::new(|_| Some("usage_source_unverified".to_string())));
    let refused = query.clone().with_test_source(Arc::new(PositiveUsageSource(full.0)));
    let error = crate::read_query::collect_binding(&refused, &binding, &family, now).unwrap_err();
    assert_eq!(error.code, wefton_foundation::core_error::ErrorCode::Unsupported);
    query.authorize = Some(Arc::new(|_| None));
    crate::read_query::collect_binding(&query.clone().with_test_source(Arc::new(partial)), &binding, &family, now).unwrap();
    assert!(runtime_holds::load(store.as_ref(), &runtime_holds::HoldKey::new("meta.muse", "default").unwrap(), ms, &mut || Ok(())).unwrap().is_some());
    crate::read_query::collect_binding(&query.clone().with_test_source(Arc::new(PositiveUsageSource(full.0))), &binding, &family, now + Duration::from_secs(1)).unwrap();
    assert_eq!(runtime_holds::load(store.as_ref(), &runtime_holds::HoldKey::new("meta.muse", "default").unwrap(), ms, &mut || Ok(())).unwrap(), None);

    // The canonical row is already inactive. A single positive reading
    // names two model pools and lifts every active spelling of both.
    let at = ms + 1500;
    let hold = |name| {
        let key = runtime_holds::HoldKey::new("meta.muse", name).unwrap();
        runtime_holds::set(store.as_ref(), RuntimeHold {
            key: key.clone(), set_at: at, reason: "quota".into(),
            kind: HoldKind::Quota { reset_at: None }, notice_sent: false,
        }, "system", &mut || Ok(())).unwrap();
        key
    };
    let canonical = hold("alpha");
    runtime_holds::clear_after_reading(store.as_ref(), &canonical.seat_pool(), at + 1, &mut || Ok(())).unwrap();
    let first = hold("alpha label");
    let another = hold("another alpha");
    let beta = hold("beta");
    let untouched = hold("gamma");
    store.insert("model-policy", &wefton_state_ports::store::InsertRecord {
        id: "policy".into(),
        fields: [("catalog".into(), JsonValue::Array(["alpha label", "another alpha"].iter().map(|name| {
            JsonValue::Object([
                ("model".into(), JsonValue::String((*name).into())),
                ("cliId".into(), JsonValue::String("alpha".into())),
                ("cli".into(), JsonValue::String("meta.muse".into())),
            ].into())
        }).collect()))].into(),
    }).unwrap();
    let mut scoped = binding;
    scoped.pool_model_associations.push(wefton_contracts::usage_records::PoolModelAssociation {
        pool: "default".into(), model_scope: Some("alpha|beta".into()),
    });
    crate::read_query::collect_binding(&query.with_test_source(Arc::new(full)), &scoped, &family, now + Duration::from_secs(2)).unwrap();
    for key in [first, another, beta] {
        assert!(runtime_holds::load(store.as_ref(), &key, ms + 2000, &mut || Ok(())).unwrap().is_none(), "recovery left {key:?}");
    }
    assert!(runtime_holds::load(store.as_ref(), &untouched, ms + 2000, &mut || Ok(())).unwrap().is_some());

}

#[test]
#[rustfmt::skip]
fn collect_binding_little_room_keeps_quota_hold_until_reset() {
    use crate::runtime_holds::{self, HoldKind, RuntimeHold};
    let (ledger, _, _, _) = budget_fakes::fixture(budget_fakes::agents(vec![], None));
    let store = Arc::new(Store::default());
    let state = Arc::new(State { base: ledger._state.clone(), store: store.clone(), audit: Audit(ledger._state.clone(), Arc::new(Mutex::new(vec![]))) });
    let now = UNIX_EPOCH + Duration::from_secs(1_794_000_000);
    let binding = wefton_contracts::usage_records::UsageBinding { project_id: "p".into(), runtime_or_route_id: "meta.muse".into(), opaque_source_binding: "source".into(), pool_model_associations: vec![], selected_at: now, assigned_at: None, statuses: BTreeMap::new(), agent_id: Some("a1".into()), current_turn: None, latest_admitted_turn_start: None, configured: true };
    let ms = now.duration_since(UNIX_EPOCH).unwrap().as_millis() as u64;
    let key = runtime_holds::HoldKey::new("meta.muse", "default").unwrap();
    runtime_holds::set(store.as_ref(), RuntimeHold { key: key.clone(), set_at: ms - 1, reason: "quota".into(), kind: HoldKind::Quota { reset_at: None }, notice_sent: false }, "system", &mut || Ok(())).unwrap();
    let reads = Arc::new(crate::read_state::read_state(state.clone()));
    let health = Arc::new(crate::health::health_episodes(state, Arc::new(budget_fakes::agents(vec![binding.clone()], None))));
    let clear_store = store.clone();
    let clear = Arc::new(move |seat: &wefton_contracts::model_ids::SeatPool, observed: std::time::SystemTime| {
        runtime_holds::clear_after_reading(clear_store.as_ref(), seat, observed.duration_since(UNIX_EPOCH).unwrap().as_millis() as u64, &mut || Ok(()))?;
        Ok(())
    });
    let mut query = crate::read_query::read_query(Arc::new(QuotaIsolation(std::sync::atomic::AtomicUsize::new(0))), Arc::new(ports::RecordingExecution::default()), reads, health).with_hold_clear(Arc::new(Policy(Arc::new(Mutex::new(JsonValue::Object(BTreeMap::new()))))), clear);
    query.authorize = Some(Arc::new(|_| None));
    let family = wefton_usage_rules::read_parse::select_family(&wefton_usage_rules::read_parse::source_families().unwrap(), "meta.muse").unwrap();
    let stay = PositiveUsageSource(r#"{"allowance":{"window":{"usedPercent":97,"resetsAtMs":1800000000000},"weekly":{"usedPercent":97,"resetsAtMs":1794500000000}}}"#);
    let mixed = PositiveUsageSource(r#"{"allowance":{"window":{"usedPercent":94,"resetsAtMs":1800000000000},"weekly":{"usedPercent":97,"resetsAtMs":1794500000000}}}"#);
    let free = PositiveUsageSource(r#"{"allowance":{"window":{"usedPercent":94,"resetsAtMs":1800000000000},"weekly":{"usedPercent":94,"resetsAtMs":1794500000000}}}"#);
    let reading = |source: &PositiveUsageSource| PositiveUsageSource(source.0);
    let held = |at_ms: u64| runtime_holds::load(store.as_ref(), &key, at_ms, &mut || Ok(())).unwrap().is_some();
    // Zero to 3 percent: still held, nothing starts.
    crate::read_query::collect_binding(&query.clone().with_test_source(Arc::new(reading(&stay))), &binding, &family, now).unwrap();
    assert!(held(ms), "3 percent room is not a reset");
    // One window under the line keeps the hold too: every covering
    // window needs room before the reset.
    crate::read_query::collect_binding(&query.clone().with_test_source(Arc::new(reading(&mixed))), &binding, &family, now + Duration::from_secs(1)).unwrap();
    assert!(held(ms + 1000), "the 3 percent window still binds");
    // Zero to 6 percent: freed once, and stays freed.
    crate::read_query::collect_binding(&query.clone().with_test_source(Arc::new(reading(&free))), &binding, &family, now + Duration::from_secs(2)).unwrap();
    assert!(!held(ms + 2000), "6 percent room frees the hold");
    crate::read_query::collect_binding(&query.clone().with_test_source(Arc::new(reading(&free))), &binding, &family, now + Duration::from_secs(3)).unwrap();
    assert!(!held(ms + 3000), "freed once, never re-held by room");
}

#[test]
#[rustfmt::skip]
fn collect_binding_reading_at_reset_frees_quota_hold() {
    use crate::runtime_holds::{self, HoldKind, RuntimeHold};
    let (ledger, _, _, _) = budget_fakes::fixture(budget_fakes::agents(vec![], None));
    let store = Arc::new(Store::default());
    let state = Arc::new(State { base: ledger._state.clone(), store: store.clone(), audit: Audit(ledger._state.clone(), Arc::new(Mutex::new(vec![]))) });
    let now = UNIX_EPOCH + Duration::from_secs(1_794_000_000);
    let binding = wefton_contracts::usage_records::UsageBinding { project_id: "p".into(), runtime_or_route_id: "meta.muse".into(), opaque_source_binding: "source".into(), pool_model_associations: vec![], selected_at: now, assigned_at: None, statuses: BTreeMap::new(), agent_id: Some("a1".into()), current_turn: None, latest_admitted_turn_start: None, configured: true };
    let ms = now.duration_since(UNIX_EPOCH).unwrap().as_millis() as u64;
    let key = runtime_holds::HoldKey::new("meta.muse", "default").unwrap();
    runtime_holds::set(store.as_ref(), RuntimeHold { key: key.clone(), set_at: ms - 1, reason: "quota".into(), kind: HoldKind::Quota { reset_at: Some(ms + 600_000) }, notice_sent: false }, "system", &mut || Ok(())).unwrap();
    let reads = Arc::new(crate::read_state::read_state(state.clone()));
    let health = Arc::new(crate::health::health_episodes(state, Arc::new(budget_fakes::agents(vec![binding.clone()], None))));
    let clear_store = store.clone();
    let clear = Arc::new(move |seat: &wefton_contracts::model_ids::SeatPool, observed: std::time::SystemTime| {
        runtime_holds::clear_after_reading(clear_store.as_ref(), seat, observed.duration_since(UNIX_EPOCH).unwrap().as_millis() as u64, &mut || Ok(()))?;
        Ok(())
    });
    let mut query = crate::read_query::read_query(Arc::new(QuotaIsolation(std::sync::atomic::AtomicUsize::new(0))), Arc::new(ports::RecordingExecution::default()), reads, health).with_hold_clear(Arc::new(Policy(Arc::new(Mutex::new(JsonValue::Object(BTreeMap::new()))))), clear);
    query.authorize = Some(Arc::new(|_| None));
    let family = wefton_usage_rules::read_parse::select_family(&wefton_usage_rules::read_parse::source_families().unwrap(), "meta.muse").unwrap();
    let little = PositiveUsageSource(r#"{"allowance":{"window":{"usedPercent":97,"resetsAtMs":1800000000000},"weekly":{"usedPercent":97,"resetsAtMs":1794500000000}}}"#);
    // Before the reset 3 percent keeps the hold.
    crate::read_query::collect_binding(&query.clone().with_test_source(Arc::new(PositiveUsageSource(little.0))), &binding, &family, now).unwrap();
    assert!(runtime_holds::load(store.as_ref(), &key, ms, &mut || Ok(())).unwrap().is_some());
    // From the reset on the hold is freed as before, even with a
    // quiet 3 percent reading beside it.
    let past = now + Duration::from_secs(601);
    crate::read_query::collect_binding(&query.with_test_source(Arc::new(little)), &binding, &family, past).unwrap();
    let past_ms = past.duration_since(UNIX_EPOCH).unwrap().as_millis() as u64;
    assert!(runtime_holds::load(store.as_ref(), &key, past_ms, &mut || Ok(())).unwrap().is_none());
}

#[test]
#[rustfmt::skip]
fn unlimited_copilot_read_releases_existing_hold() {
    use crate::runtime_holds::{self, HoldKind, RuntimeHold};
    let (ledger, _, _, _) = budget_fakes::fixture(budget_fakes::agents(vec![], None));
    let store = Arc::new(Store::default());
    let state = Arc::new(State { base: ledger._state.clone(), store: store.clone(), audit: Audit(ledger._state.clone(), Arc::new(Mutex::new(vec![]))) });
    let now = UNIX_EPOCH + Duration::from_secs(1_794_000_000);
    let binding = wefton_contracts::usage_records::UsageBinding { project_id: "p".into(), runtime_or_route_id: "github.copilot".into(), opaque_source_binding: "source".into(), pool_model_associations: vec![], selected_at: now, assigned_at: None, statuses: BTreeMap::new(), agent_id: Some("a1".into()), current_turn: None, latest_admitted_turn_start: None, configured: true };
    let ms = now.duration_since(UNIX_EPOCH).unwrap().as_millis() as u64;
    let key = runtime_holds::HoldKey::new("github.copilot", "default").unwrap();
    runtime_holds::set(store.as_ref(), RuntimeHold { key: key.clone(), set_at: ms - 1, reason: "quota".into(), kind: HoldKind::Quota { reset_at: Some(ms + 60_000) }, notice_sent: false }, "system", &mut || Ok(())).unwrap();
    let reads = Arc::new(crate::read_state::read_state(state.clone()));
    let health = Arc::new(crate::health::health_episodes(state, Arc::new(budget_fakes::agents(vec![binding.clone()], None))));
    let clear_store = store.clone();
    let clear = Arc::new(move |seat: &wefton_contracts::model_ids::SeatPool, observed: std::time::SystemTime| {
        runtime_holds::clear_after_reading(clear_store.as_ref(), seat, observed.duration_since(UNIX_EPOCH).unwrap().as_millis() as u64, &mut || Ok(()))?;
        Ok(())
    });
    let mut query = crate::read_query::read_query(Arc::new(QuotaIsolation(std::sync::atomic::AtomicUsize::new(0))), Arc::new(ports::RecordingExecution::default()), reads, health).with_hold_clear(Arc::new(Policy(Arc::new(Mutex::new(JsonValue::Object(BTreeMap::new()))))), clear);
    query.authorize = Some(Arc::new(|_| None));
    let family = wefton_usage_rules::read_parse::select_family(&wefton_usage_rules::read_parse::source_families().unwrap(), "github.copilot").unwrap();
    let ping = r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":4}}"#;
    let quota = r#"{"jsonrpc":"2.0","id":2,"result":{"quotaSnapshots":{"premium_interactions":{"isUnlimitedEntitlement":true}}}}"#;
    let text = format!("Content-Length: {}\r\n\r\n{ping}Content-Length: {}\r\n\r\n{quota}", ping.len(), quota.len());
    struct Source(String);
    impl wefton_isolation::usage_source::UsageSourcePort for Source {
        fn launch(&self, _: &wefton_contracts::usage_records::UsageLaunchContext, _: &wefton_isolation::usage_source::UsageSourceCommand<'_>, _: Option<&str>, _: Duration) -> Result<String, WeftonError> { Ok(self.0.clone()) }
    }
    crate::read_query::collect_binding(&query.with_test_source(Arc::new(Source(text))), &binding, &family, now).unwrap();
    assert!(runtime_holds::load(store.as_ref(), &key, ms, &mut || Ok(())).unwrap().is_none());
}

#[test]
#[rustfmt::skip]
fn a_daily_count_a_person_set_holds_and_is_said_once() {
    use wefton_feature_ports::compose::{BoundService, ServiceSlot, bind_service, open_service_graph, service_graph, service_handles};
    use wefton_feature_ports::usage::{PreTurnAdmission, UsageService};
    let (mut ledger, _, _, _) = budget_fakes::fixture(budget_fakes::agents(vec![], None));
    let store = Arc::new(Store::default()); let state = Arc::new(State { base: ledger._state.clone(), store: store.clone(), audit: Audit(ledger._state.clone(), Arc::new(Mutex::new(vec![]))) });
    ledger._state = state.clone(); let mut graph = service_graph(2).unwrap(); let handles = Arc::new(service_handles(&graph)); let other = ports::graph_fixtures::owner();
    for (slot, service) in ports::graph_fixtures::bindings(&other) { if slot != ServiceSlot::Projects && slot != ServiceSlot::Agents { bind_service(&handles, service).unwrap(); } } bind_service(&handles, BoundService::Agents(Arc::new(budget_fakes::agents(vec![], None)))).unwrap();
    let policy = Arc::new(Mutex::new(JsonValue::Object(BTreeMap::new()))); bind_service(&handles, BoundService::Projects(Arc::new(Policy(policy.clone())))).unwrap(); open_service_graph(&mut graph, &ports::graph_fixtures::deadline()).unwrap();
    let reads = Arc::new(crate::read_state::read_state(state.clone())); let health = Arc::new(crate::health::health_episodes(state.clone(), handles.clone()));
    let query = Arc::new(crate::read_query::read_query(handles.clone(), Arc::new(ports::RecordingExecution::default()), reads.clone(), health));
    let report = Arc::new(crate::report_service::report_service(state.clone(), handles.clone(), handles.clone(), handles.clone(), Arc::new(crate::accounting::receipt_store(state.clone())), Arc::new(ledger), query));
    let mut pacing = crate::pacing_compose::pacing_compose(state.clone(), handles.clone(), handles.clone(), handles, reads.clone(), reads, report); crate::pacing_compose::test_audit_owner(&mut pacing, Arc::new(ports::RecordingClock::default()), std::env::current_dir().unwrap().join("virtual/admission-audit.lock"));
    let request = wefton_feature_ports::usage::TurnReservationRequest { project_id: "p".into(), runtime_plugin_id: "runtime.r".into(), agent_id: "a1".into(), message_id: "m1".into(), attempt: 1, now: UNIX_EPOCH + Duration::from_secs(1_794_873_600) };
    let lock = wefton_state_ports::store::project_lock::ProjectLock::acquire(store.as_ref(), "p").unwrap(); let token = admission_token::token("p", "agent:a");
    crate::pacing_compose::lift_pacing(state.as_ref(), "p", "runtime.r", request.now + std::time::Duration::from_secs(3600), "human:test").unwrap();
    let mut next = request.clone();
    *policy.lock().unwrap() = JsonValue::Object(BTreeMap::from([("usage".into(), JsonValue::Object(BTreeMap::from([("fallback_turns_per_day".into(), JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(30)))])))]));
    for turn in 0..30 {
        next.attempt = turn + 1;
        let out = pacing.admit_turn(&next, "agent:a", &wefton_contracts::model_ids::SeatPool::new(&next.runtime_plugin_id, None, None, None), false, &token, &lock);
        assert!(matches!(out, Ok(PreTurnAdmission::Budget(ref value)) if value.ok), "turn {turn}: {}", match &out { Ok(PreTurnAdmission::Budget(value)) => format!("budget ok={} {:?}", value.ok, value.reservation_id), Ok(_) => "another path".into(), Err(error) => format!("{error:?}") });
    }
    next.attempt = 31;
    let over = pacing.admit_turn(&next, "agent:a", &wefton_contracts::model_ids::SeatPool::new(&next.runtime_plugin_id, None, None, None), false, &token, &lock);
    assert!(!matches!(over, Ok(PreTurnAdmission::Budget(ref value)) if value.ok), "the 31st turn of the day went on");
    let notices = store.0.lock().unwrap().values().filter(|row| row.fields.get("reason") == Some(&JsonValue::String("usage_unreadable".into())) && row.fields.get("kind") == Some(&JsonValue::String("notice".into()))).count();
    assert_eq!(notices, 1);
    // Without a count of a person's own, work goes on however much was done.
    *policy.lock().unwrap() = JsonValue::Object(BTreeMap::new());
    next.attempt = 32;
    let on = pacing.admit_turn(&next, "agent:a", &wefton_contracts::model_ids::SeatPool::new(&next.runtime_plugin_id, None, None, None), false, &token, &lock);
    assert!(matches!(on, Ok(PreTurnAdmission::Budget(ref value)) if value.ok), "no count set, yet stopped");
    lock.release().unwrap();
}

/// Agy's two pools keep apart deadlines. Room for
/// one frees exactly that one; the other stays held with its reset.
#[test]
#[rustfmt::skip]
fn agy_pools_clear_apart() {
    use crate::runtime_holds::{self, HoldKind, RuntimeHold};
    let store = Arc::new(Store::default());
    let at = 1_794_000_000_000u64;
    for group in ["gemini", "3p"] {
        let key = runtime_holds::HoldKey::new("google.agy", group).unwrap();
        runtime_holds::set(store.as_ref(), RuntimeHold {
            key, set_at: at, reason: "quota".into(),
            kind: HoldKind::Quota { reset_at: Some(at + 3_600_000) }, notice_sent: true,
        }, "system", &mut || Ok(())).unwrap();
    }
    let gemini = runtime_holds::HoldKey::new("google.agy", "gemini").unwrap();
    assert!(runtime_holds::clear_after_reading(store.as_ref(), &gemini.seat_pool(), at + 1, &mut || Ok(())).unwrap());
    assert!(runtime_holds::load(store.as_ref(), &gemini, at + 1, &mut || Ok(())).unwrap().is_none(), "room frees gemini");
    let third = runtime_holds::HoldKey::new("google.agy", "3p").unwrap();
    let kept = runtime_holds::load(store.as_ref(), &third, at + 1, &mut || Ok(())).unwrap().expect("3p stays held");
    assert!(matches!(kept.kind, HoldKind::Quota { reset_at: Some(end) } if end == at + 3_600_000), "3p keeps its reset");
}

/// A room reading clears only when it is newer than
/// the hold. A stale round-start clock misses a hold set mid-round; the
/// clock read at the ask clears it.
#[test]
#[rustfmt::skip]
fn clear_needs_an_observation_newer_than_the_hold() {
    use crate::runtime_holds::{self, HoldKind, RuntimeHold};
    let store = Arc::new(Store::default());
    let at = 1_794_000_000_000u64;
    let key = runtime_holds::HoldKey::new("openai.codex", "default").unwrap();
    runtime_holds::set(store.as_ref(), RuntimeHold {
        key: key.clone(), set_at: at, reason: "quota".into(),
        kind: HoldKind::Quota { reset_at: Some(at + 3_600_000) }, notice_sent: true,
    }, "system", &mut || Ok(())).unwrap();
    assert!(!runtime_holds::clear_after_reading(store.as_ref(), &key.seat_pool(), at, &mut || Ok(())).unwrap());
    assert!(runtime_holds::load(store.as_ref(), &key, at, &mut || Ok(())).unwrap().is_some(), "a stale clock misses the hold");
    assert!(runtime_holds::clear_after_reading(store.as_ref(), &key.seat_pool(), at + 1, &mut || Ok(())).unwrap());
    assert!(runtime_holds::load(store.as_ref(), &key, at + 1, &mut || Ok(())).unwrap().is_none(), "the ask-time clock clears it");
}

/// Rubbish, an empty answer and no answer never read
/// as room: the hold stays with its reset, and the round goes on.
#[test]
#[rustfmt::skip]
fn rubbish_and_empty_answers_keep_the_hold() {
    use crate::runtime_holds::{self, HoldKind, RuntimeHold};
    let (ledger, _, _, _) = budget_fakes::fixture(budget_fakes::agents(vec![], None));
    let store = Arc::new(Store::default());
    let state = Arc::new(State { base: ledger._state.clone(), store: store.clone(), audit: Audit(ledger._state.clone(), Arc::new(Mutex::new(vec![]))) });
    let now = UNIX_EPOCH + Duration::from_secs(1_794_000_000);
    let binding = wefton_contracts::usage_records::UsageBinding { project_id: "p".into(), runtime_or_route_id: "meta.muse".into(), opaque_source_binding: "source".into(), pool_model_associations: vec![], selected_at: now, assigned_at: None, statuses: BTreeMap::new(), agent_id: Some("a1".into()), current_turn: None, latest_admitted_turn_start: None, configured: true };
    let ms = now.duration_since(UNIX_EPOCH).unwrap().as_millis() as u64;
    let key = runtime_holds::HoldKey::new("meta.muse", "default").unwrap();
    runtime_holds::set(store.as_ref(), RuntimeHold { key: key.clone(), set_at: ms - 1, reason: "quota".into(), kind: HoldKind::Quota { reset_at: Some(ms + 60_000) }, notice_sent: true }, "system", &mut || Ok(())).unwrap();
    let reads = Arc::new(crate::read_state::read_state(state.clone()));
    let health = Arc::new(crate::health::health_episodes(state, Arc::new(budget_fakes::agents(vec![binding.clone()], None))));
    let clear_store = store.clone();
    let clear = Arc::new(move |seat: &wefton_contracts::model_ids::SeatPool, observed: std::time::SystemTime| {
        runtime_holds::clear_after_reading(clear_store.as_ref(), seat, observed.duration_since(UNIX_EPOCH).unwrap().as_millis() as u64, &mut || Ok(()))?;
        Ok(())
    });
    let mut query = crate::read_query::read_query(Arc::new(QuotaIsolation(std::sync::atomic::AtomicUsize::new(0))), Arc::new(ports::RecordingExecution::default()), reads, health).with_hold_clear(Arc::new(Policy(Arc::new(Mutex::new(JsonValue::Object(BTreeMap::new()))))), clear);
    query.authorize = Some(Arc::new(|_| None));
    let family = wefton_usage_rules::read_parse::select_family(&wefton_usage_rules::read_parse::source_families().unwrap(), "meta.muse").unwrap();
    for text in ["{{{not json", "{}", ""] {
        let _ = crate::read_query::collect_binding(&query.clone().with_test_source(Arc::new(PositiveUsageSource(text))), &binding, &family, now);
        assert!(runtime_holds::load(store.as_ref(), &key, ms, &mut || Ok(())).unwrap().is_some(), "hold stays on {text:?}");
    }
}

include!("usage_reading_day.rs");

#[allow(dead_code)]
#[path = "dispatch_support/fixture.rs"]
pub(crate) mod fixture;
#[allow(dead_code)]
#[path = "../../../testkit/src/slot_fixture.rs"]
mod full_slot_fixture;
use fixture::*;
use std::{collections::BTreeMap, sync::Arc};
use wefton_feature_ports::compose::compose_dispatch::compose_auto_review::{
    AutoReviewOutcome, after_report,
};
use wefton_feature_ports::compose::{self, BoundService, ServiceSlot};
use wefton_feature_ports::messages::{DispatchAction, MessageService};
use wefton_feature_ports::review::ReviewService;
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::store::{InsertRecord, StatePorts};

pub(crate) struct FakeReview {
    pub(crate) calls: std::sync::Mutex<Vec<(String, String, String)>>,
    pub(crate) focuses: std::sync::Mutex<Vec<Option<String>>>,
    pub(crate) partitioned_calls: std::sync::Mutex<Vec<(String, String, Vec<JsonValue>)>>,
    state: Arc<fixture::FakeState>,
    fail_selection: std::sync::atomic::AtomicBool,
    two_areas: std::sync::atomic::AtomicBool,
    incomplete_scope: std::sync::atomic::AtomicBool,
    malformed_scope: std::sync::atomic::AtomicBool,
    fail_scope: std::sync::atomic::AtomicBool,
    /// The assignment gives the review to "r2" whoever was asked.
    substitutes: std::sync::atomic::AtomicBool,
}
impl wefton_feature_ports::review::ReviewService for FakeReview {
    fn assign(
        &self,
        _: &str,
    ) -> Result<
        wefton_feature_ports::review::ReviewAssignment,
        wefton_foundation::core_error::WeftonError,
    > {
        unreachable!()
    }
    fn evidence(
        &self,
        _: &str,
    ) -> Result<
        Vec<wefton_feature_ports::review::EvidenceRef>,
        wefton_foundation::core_error::WeftonError,
    > {
        unreachable!()
    }
    fn packet(
        &self,
        _: &str,
    ) -> Result<
        wefton_feature_ports::review::ReviewPacket,
        wefton_foundation::core_error::WeftonError,
    > {
        unreachable!()
    }
    fn verdict(
        &self,
        _: &str,
    ) -> Result<wefton_feature_ports::review::Verdict, wefton_foundation::core_error::WeftonError>
    {
        unreachable!()
    }
    fn cross_vendor(
        &self,
        _: &str,
        reviewer: &str,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        if self
            .fail_selection
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err(wefton_foundation::core_error::WeftonError {
                code: wefton_foundation::core_error::ErrorCode::Conflict,
                message: "selection failed".into(),
                details: Default::default(),
            });
        }
        Ok(reviewer == "r2" || reviewer == "r3")
    }
    fn assign_review(
        &self,
        task: &str,
        actor: &str,
        reviewer: &str,
        focus: Option<&str>,
        _: bool,
        _: Option<&str>,
    ) -> Result<JsonValue, wefton_foundation::core_error::WeftonError> {
        self.focuses.lock().unwrap().push(focus.map(str::to_owned));
        self.calls
            .lock()
            .unwrap()
            .push((task.into(), actor.into(), reviewer.into()));
        self.state
            .store()
            .update("tasks", task, None, &mut |record| {
                record
                    .fields
                    .insert("reviewerAgentId".into(), JsonValue::String(reviewer.into()));
                record.fields.insert(
                    "reviewRequestMessageId".into(),
                    JsonValue::String("request".into()),
                );
                Ok(Some(record.clone()))
            })?;
        if self.substitutes.load(std::sync::atomic::Ordering::SeqCst) {
            return Ok(JsonValue::Object(
                [("reviewerAgentId".into(), JsonValue::String("r2".into()))].into(),
            ));
        }
        Ok(JsonValue::Null)
    }
    fn record_review(
        &self,
        task: &str,
        _: &str,
        reviewer: &str,
        verdict: &str,
        _: Option<&str>,
        _: Option<&str>,
    ) -> Result<JsonValue, wefton_foundation::core_error::WeftonError> {
        self.state
            .store()
            .update("tasks", task, None, &mut |record| {
                if verdict == "FAIL" {
                    record
                        .fields
                        .insert("state".into(), JsonValue::String("IN_PROGRESS".into()));
                    record.fields.insert(
                        "reworkRound".into(),
                        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1)),
                    );
                } else {
                    let revision = record.fields.get("reportRevision").cloned().unwrap();
                    let review = JsonValue::Object(BTreeMap::from([
                        ("id".into(), JsonValue::String("fake-review".into())),
                        ("reviewedOid".into(), JsonValue::String(DELIVERY_OID.into())),
                        ("reviewerAgentId".into(), JsonValue::String(reviewer.into())),
                        ("verdict".into(), JsonValue::String("PASS".into())),
                        ("reportRevision".into(), revision),
                    ]));
                    record
                        .fields
                        .insert("tip".into(), JsonValue::String(DELIVERY_OID.into()));
                    record
                        .fields
                        .insert("reviews".into(), JsonValue::Array(vec![review]));
                }
                Ok(Some(record.clone()))
            })?;
        Ok(JsonValue::Object(BTreeMap::from([(
            "projectId".into(),
            JsonValue::String(PROJECT.into()),
        )])))
    }
    fn run_task_checks(
        &self,
        _: &str,
        _: Option<u64>,
        _: &std::path::Path,
        _: &[String],
        _: &std::path::Path,
    ) -> Result<JsonValue, wefton_foundation::core_error::WeftonError> {
        unreachable!()
    }
    fn review_partition_scope(
        &self,
        _: &str,
        max_parts: usize,
    ) -> Result<JsonValue, wefton_foundation::core_error::WeftonError> {
        if self.fail_scope.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(wefton_foundation::core_error::WeftonError {
                code: wefton_foundation::core_error::ErrorCode::IoError,
                message: "scope store failed".into(),
                details: Default::default(),
            });
        }
        if self
            .incomplete_scope
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Ok(JsonValue::Object(BTreeMap::from([
                ("complete".into(), JsonValue::Bool(false)),
                (
                    "reason".into(),
                    JsonValue::String("review_scope_incomplete".into()),
                ),
                ("areas".into(), JsonValue::Array(Vec::new())),
            ])));
        }
        if self
            .malformed_scope
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Ok(JsonValue::Object(BTreeMap::from([
                ("complete".into(), JsonValue::Bool(true)),
                (
                    "areas".into(),
                    JsonValue::Array(vec![JsonValue::Object(BTreeMap::from([
                        ("area".into(), JsonValue::String("docs".into())),
                        (
                            "lines".into(),
                            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                                1,
                            )),
                        ),
                        (
                            "files".into(),
                            JsonValue::Array(vec![JsonValue::Bool(true)]),
                        ),
                    ]))]),
                ),
            ])));
        }
        if !self.two_areas.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(wefton_foundation::core_error::WeftonError {
                code: wefton_foundation::core_error::ErrorCode::Unsupported,
                message: "partition scope unavailable".to_string(),
                details: Default::default(),
            });
        }
        let docs = JsonValue::Object(BTreeMap::from([
            ("area".into(), JsonValue::String("docs".into())),
            (
                "lines".into(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1200)),
            ),
            (
                "files".into(),
                JsonValue::Array(vec![JsonValue::String("docs/a.txt".into())]),
            ),
        ]));
        let lib = JsonValue::Object(BTreeMap::from([
            ("area".into(), JsonValue::String("lib".into())),
            (
                "lines".into(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(800)),
            ),
            (
                "files".into(),
                JsonValue::Array(vec![JsonValue::String("lib/b.txt".into())]),
            ),
        ]));
        let areas = if max_parts <= 1 {
            vec![JsonValue::Object(BTreeMap::from([
                ("area".into(), JsonValue::String("docs".into())),
                (
                    "lines".into(),
                    JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(2000)),
                ),
                (
                    "files".into(),
                    JsonValue::Array(vec![
                        JsonValue::String("docs/a.txt".into()),
                        JsonValue::String("lib/b.txt".into()),
                    ]),
                ),
            ]))]
        } else {
            vec![docs, lib]
        };
        Ok(JsonValue::Object(BTreeMap::from([
            ("complete".into(), JsonValue::Bool(true)),
            ("areas".into(), JsonValue::Array(areas)),
        ])))
    }
    fn assign_partitioned_review(
        &self,
        task: &str,
        actor: &str,
        assignments: &[JsonValue],
    ) -> Result<JsonValue, wefton_foundation::core_error::WeftonError> {
        if !self.two_areas.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(wefton_foundation::core_error::WeftonError {
                code: wefton_foundation::core_error::ErrorCode::Unsupported,
                message: "partitioned assign unavailable".to_string(),
                details: Default::default(),
            });
        }
        self.partitioned_calls.lock().unwrap().push((
            task.into(),
            actor.into(),
            assignments.to_vec(),
        ));
        Ok(JsonValue::Object(BTreeMap::from([(
            "reason".into(),
            JsonValue::String("review_parts_assigned".into()),
        )])))
    }
}
fn setup(actor: &str) -> (Fx, String, compose::ServiceGraph, compose::ServiceHandles) {
    let (f, id, graph, h, _) = setup_review(actor);
    (f, id, graph, h)
}
pub(crate) fn setup_review(
    actor: &str,
) -> (
    Fx,
    String,
    compose::ServiceGraph,
    compose::ServiceHandles,
    Arc<FakeReview>,
) {
    let f = fx_custom(
        Some(LEAD_ID),
        &[
            LEAD_ID,
            WORKER_ID,
            WORKER2_ID,
            "d1",
            "r1",
            "r2",
            "r3",
            "researcher-1",
        ],
    );
    let review = Arc::new(FakeReview {
        calls: Default::default(),
        focuses: Default::default(),
        partitioned_calls: Default::default(),
        state: f.state.clone(),
        fail_selection: std::sync::atomic::AtomicBool::new(false),
        two_areas: std::sync::atomic::AtomicBool::new(false),
        incomplete_scope: std::sync::atomic::AtomicBool::new(false),
        malformed_scope: std::sync::atomic::AtomicBool::new(false),
        fail_scope: std::sync::atomic::AtomicBool::new(false),
        substitutes: std::sync::atomic::AtomicBool::new(false),
    });
    let mut request = req(actor);
    request.assignee_agent_id = Some("d1".into());
    let id = must_create(&f, &request).id;
    f.state
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: PROJECT.into(),
                fields: BTreeMap::new(),
            },
        )
        .unwrap();
    f.state
        .store()
        .insert(
            "leases",
            &InsertRecord {
                id: PROJECT.into(),
                fields: [
                    ("holderId".into(), JsonValue::String(LEAD_ID.into())),
                    (
                        "expiresAt".into(),
                        JsonValue::String("2099-01-01T00:00:00Z".into()),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    let (graph, h) = rebuild_with(&f, review.clone());
    (f, id, graph, h, review)
}
type BeforeResultCommit = Arc<dyn Fn() + Send + Sync>;

struct DeliveryState(Arc<fixture::FakeState>, Option<BeforeResultCommit>);

impl StatePorts for DeliveryState {
    fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
        self
    }
    fn project_store(
        &self,
        _: &str,
    ) -> Result<&dyn wefton_state_ports::store::StorePort, wefton_foundation::core_error::WeftonError>
    {
        Ok(self)
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        self.0.audit()
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        self.0.filesystem()
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self.0.credentials()
    }
}

use wefton_foundation::core_error::WeftonError;
use wefton_state_ports::store::{
    AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, LockOptions, StorePort,
    StoredRecord, VersionedPatch,
};

impl StorePort for DeliveryState {
    fn get(&self, c: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        self.0.store().get(c, id)
    }
    fn list(
        &self,
        c: &str,
        p: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        self.0.store().list(c, p)
    }
    fn insert(
        &self,
        c: &str,
        r: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.0.store().insert(c, r)
    }
    fn update(
        &self,
        c: &str,
        id: &str,
        v: Option<u64>,
        f: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.0.store().update(c, id, v, f)
    }
    fn update_many(
        &self,
        c: &str,
        p: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        self.0.store().update_many(c, p)
    }
    fn delete(
        &self,
        c: &str,
        id: &str,
        v: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        self.0.store().delete(c, id, v)
    }
    fn prune(
        &self,
        c: &str,
        p: &dyn Fn(&StoredRecord) -> bool,
        dry: bool,
    ) -> Result<Vec<String>, WeftonError> {
        self.0.store().prune(c, p, dry)
    }
    fn archive_and_prune(
        &self,
        c: &str,
        a: &str,
        p: &dyn Fn(&StoredRecord) -> bool,
        f: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        self.0.store().archive_and_prune(c, a, p, f)
    }
    fn commit_batch(&self, changes: &[AuditedChange]) -> Result<DurableCommit<()>, WeftonError> {
        self.0.store().commit_batch(changes)
    }
    fn commit_batch_reading(
        &self,
        reads: &[wefton_state_ports::store::ReadRow],
        changes: &[AuditedChange],
    ) -> Result<DurableCommit<()>, WeftonError> {
        if let Some(before) = &self.1 {
            before();
        }
        self.0.store().commit_batch_reading(reads, changes)
    }
    fn commit_audited(
        &self,
        c: &[AuditedChange],
        o: &[AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        self.0.store().commit_audited(c, o)
    }
    fn commit_audited_at_head(
        &self,
        c: &[AuditedChange],
        o: &[AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        if let [
            AuditedChange::Insert { collection, record },
            replace @ AuditedChange::Replace { .. },
        ] = c
            && collection == "messages"
        {
            self.0
                .store()
                .commit_audited_at_head(std::slice::from_ref(replace), o)?;
            self.0.store().insert(collection, record)?;
            Ok(DurableCommit { value: () })
        } else {
            self.0.store().commit_audited_at_head(c, o)
        }
    }
    fn acquire_file_lock(
        &self,
        path: &std::path::Path,
        options: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        self.0.store().acquire_file_lock(path, options)
    }
}

pub(crate) const DELIVERY_OID: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
struct DeliveryGit;

impl wefton_execution_ports::process::GitRunPort for DeliveryGit {
    fn run_git(
        &self,
        _: &std::path::Path,
        _: &[String],
        _: &wefton_contracts::child_env::ChildEnvironment,
        _: Option<&[u8]>,
        _repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<wefton_execution_ports::process::GitRunOutput, WeftonError> {
        Ok(wefton_execution_ports::process::GitRunOutput {
            exit_code: 0,
            stdout: DELIVERY_OID.as_bytes().to_vec(),
            stderr: Vec::new(),
        })
    }
}

#[cfg(windows)]
fn fixture_refused() -> WeftonError {
    WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Conflict,
        message:
            "A sealed candidate for this assignment and report revision could not be confirmed"
                .into(),
        details: [(
            "reason".into(),
            JsonValue::String("win_candidate_unconfirmed".into()),
        )]
        .into(),
    }
}

#[cfg(windows)]
struct FixtureCollector;

#[cfg(windows)]
struct FixtureLease(wefton_messages::task_lifecycle::CandidateWitness);

#[cfg(windows)]
impl wefton_messages::task_lifecycle::CandidateLease for FixtureLease {
    fn witness(&self) -> &wefton_messages::task_lifecycle::CandidateWitness {
        &self.0
    }
    fn revalidate(&self, _: &dyn wefton_state_ports::store::StatePorts) -> Result<(), WeftonError> {
        Ok(())
    }
    fn registered(self: Box<Self>) {}
}

#[cfg(windows)]
impl wefton_messages::task_lifecycle::NativeReportGit for FixtureCollector {
    fn collect(
        &self,
        _: &dyn wefton_state_ports::store::StatePorts,
        worker: &wefton_state_ports::store::StoredRecord,
        scope: &wefton_messages::task_lifecycle::CandidateScope,
        claimed_tip: &str,
    ) -> Result<
        Box<dyn wefton_messages::task_lifecycle::CandidateLease>,
        wefton_messages::task_lifecycle::CandidateCollectionError,
    > {
        let failure = wefton_messages::task_lifecycle::CandidateCollectionError::Refused;
        if worker.fields.get("testCollectorReply")
            != Some(&JsonValue::String("b461-fixture".into()))
        {
            return Err(failure(fixture_refused()));
        }
        let witness = wefton_messages::task_lifecycle::CandidateWitness {
            scope: scope.clone(),
            base: "b".repeat(40),
            tip: claimed_tip.to_owned(),
            repo_identity: "b461 fixture repository".into(),
            reference: scope.candidate_ref().map_err(failure)?,
            owner_epoch: "b461-fixture".into(),
        };
        Ok(Box::new(FixtureLease(witness)))
    }
    fn verify_registered(
        &self,
        _: &dyn wefton_state_ports::store::StatePorts,
        witness: &wefton_messages::task_lifecycle::CandidateWitness,
    ) -> Result<(), WeftonError> {
        if witness.owner_epoch == "b461-fixture"
            && witness.repo_identity == "b461 fixture repository"
        {
            Ok(())
        } else {
            Err(fixture_refused())
        }
    }
    fn cleanup_closed(
        &self,
        state: &dyn wefton_state_ports::store::StatePorts,
        witness: &wefton_messages::task_lifecycle::CandidateWitness,
    ) -> Result<(), WeftonError> {
        self.verify_registered(state, witness)
    }
}

pub(crate) fn messages_facade(f: &Fx) -> Arc<dyn MessageService> {
    messages_with_result_observer(f, None)
}

fn messages_with_result_observer(
    f: &Fx,
    before_commit: Option<BeforeResultCommit>,
) -> Arc<dyn MessageService> {
    let tasks = f.tasks.clone();
    #[cfg(windows)]
    let tasks = tasks.with_native_report_git(Arc::new(FixtureCollector));
    let sender = wefton_messages::msg_send::message_sender(
        Arc::new(DeliveryState(f.state.clone(), before_commit)),
        f.agents.clone(),
        tasks.clone().with_git(Arc::new(DeliveryGit)),
        f.clock.clone(),
    );
    let query = wefton_messages::msg_query::message_query(
        f.state.clone(),
        f.agents.clone(),
        Arc::new(Tokens),
    );
    let waiter = wefton_messages::wait_events::event_waiter(
        f.state.clone(),
        f.agents.clone(),
        query.clone(),
        f.clock.clone(),
    );
    let settlement = wefton_messages::tasks_messages::recovery_settlement::production_settlement(
        f.state.clone(),
        f.clock.clone(),
    );
    Arc::new(wefton_messages::message_service::message_service_facade(
        sender,
        query,
        tasks,
        waiter,
        settlement,
        f.agents.clone(),
    ))
}

pub(crate) fn rebuild_with(
    f: &Fx,
    review: Arc<dyn ReviewService>,
) -> (compose::ServiceGraph, compose::ServiceHandles) {
    compose_result_observer(f, review, None)
}

fn compose_result_observer(
    f: &Fx,
    review: Arc<dyn ReviewService>,
    before_commit: Option<BeforeResultCommit>,
) -> (compose::ServiceGraph, compose::ServiceHandles) {
    let mut graph = compose::service_graph(1).unwrap();
    let h = compose::service_handles(&graph);
    let messages = match before_commit {
        Some(before) => messages_with_result_observer(f, Some(before)),
        None => messages_facade(f),
    };
    compose::bind_service(&h, BoundService::Agents(f.agents.clone())).unwrap();
    compose::bind_service(&h, BoundService::Messages(messages)).unwrap();
    compose::bind_service(&h, BoundService::Review(review)).unwrap();
    for (slot, svc) in full_slot_fixture::services_of(&full_slot_fixture::new_mock()) {
        if slot != ServiceSlot::Agents
            && slot != ServiceSlot::Messages
            && slot != ServiceSlot::Review
        {
            compose::bind_service(&h, svc).unwrap();
        }
    }
    let hook: compose::ServiceOpenRecoveryAction = Arc::new(|_| Ok(()));
    compose::register_service_open_recovery(&h, &hook).unwrap();
    let deadline = wefton_contracts::platform_records::PlatformDeadline {
        operation_id: "test".into(),
        phase: "open".into(),
        remaining_ms: 1,
        absolute_not_after_utc: None,
        clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
    };
    compose::open_service_graph(&mut graph, &deadline).unwrap();
    (graph, h)
}

fn report_t0(f: &Fx, id: &str, h: &compose::ServiceHandles) {
    h.dispatch_action(
        id,
        "agent:d1",
        &DispatchAction::Assign {
            seat: WORKER_ID.into(),
            tier: "T0".into(),
            review: "none".into(),
            reviewer: "any".into(),
            skills: Vec::new(),
        },
    )
    .unwrap();
    let artifact = JsonValue::Object(BTreeMap::from([(
        "path".into(),
        JsonValue::String("result.txt".into()),
    )]));
    raw_set(
        f,
        id,
        "reworkRound",
        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1)),
    );
    let check = JsonValue::Object(BTreeMap::from([(
        "name".into(),
        JsonValue::String("check-one".into()),
    )]));
    h.report_task(id, WORKER, &[artifact], &[check], Some("finished"))
        .unwrap();
    let task = f.state.store().get("tasks", id).unwrap().unwrap();
    assert!(wefton_feature_ports::messages::report_delivery(&task.fields, 1).is_some());
}
#[test]
fn dependson_result_retries_if_the_lease_transfers_inside_delivery() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use wefton_feature_ports::compose::compose_dispatch::compose_auto_review::deliver_report_results;

    let (f, task, _graph, _handles, review) = setup_review(LEAD);
    let state = f.state.clone();
    let agents = f.agents.clone();
    let switched = AtomicBool::new(false);
    let before = Arc::new(move || {
        if !switched.swap(true, Ordering::SeqCst) {
            state
                .store()
                .update("leases", PROJECT, None, &mut |row| {
                    row.fields
                        .insert("holderId".into(), JsonValue::String(WORKER2_ID.into()));
                    Ok(Some(row.clone()))
                })
                .unwrap();
            agents.set_leader(PROJECT, WORKER2_ID);
        }
    });
    let (_graph, h) = compose_result_observer(&f, review, Some(before));
    h.dispatch_action(
        &task,
        "agent:d1",
        &DispatchAction::Assign {
            seat: WORKER_ID.into(),
            tier: "T0".into(),
            review: "none".into(),
            reviewer: "any".into(),
            skills: vec![],
        },
    )
    .unwrap();
    h.report_task(&task, WORKER, &[], &[], Some("system result"))
        .unwrap();
    assert!(
        f.state
            .store()
            .list("messages", &|row| row.id.starts_with("auto-review:"))
            .unwrap()
            .is_empty()
    );
    assert!(!stored_has_field(&f, &task, "reportDeliveries"));
    deliver_report_results(&h, PROJECT).unwrap();
    deliver_report_results(&h, PROJECT).unwrap();
    let messages = f
        .state
        .store()
        .list("messages", &|row| row.id.starts_with("auto-review:"))
        .unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(
        messages[0].fields["to"],
        JsonValue::String(WORKER2_ID.into())
    );
    assert_eq!(
        messages[0].fields["from"],
        JsonValue::String("system:wefton".into())
    );
}

#[path = "auto_review_tests.rs"]
mod auto_review_tests;

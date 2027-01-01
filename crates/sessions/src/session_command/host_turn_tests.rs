//! Host turns emit turn.alive at the policy interval until lock release.
//!
//! The test enters through the production host-turn entry with stub services,
//! store, transport and a controllable clock installed as the coordinator
//! clock -- the same input `host_turn::run` already takes and the same place
//! production gets the real ticker, so the dispatch loop's own
//! `elapsed >= next_heartbeat` path drives every offer with no test-only
//! branch anywhere on the production path. Inside the agent-lock body a
//! ticker thread advances the clock k times, one interval per recorded
//! `turn.alive` writer line (bounded condvar waits, no sleeps), while the
//! fixture transport holds the turn open until k lines are recorded; the test
//! reads c1 while still holding the lock. It checks that dispatch has
//! stopped and drained the mailbox and the writer has relinquished it
//! before the lock releases, then advances m more ticks and checks c2.

// Shared refusal-owner support; only `owner`, `bindings` and `deadline` are
// used here, the rest serves the integration targets that include it too.
#[path = "../../tests/it/support/host_turn_deadline.rs"]
pub(super) mod deadline_support;
#[allow(dead_code)]
#[path = "../../../feature-ports/tests/it/u_n01_graph_owner_support/mod.rs"]
mod graph_support;
use crate::session_command::host_input_tests;
use crate::session_command::turn_context::tests as turn_context_tests;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{
    Arc, Condvar, LazyLock, Mutex,
    atomic::{AtomicU64, AtomicUsize, Ordering},
};
use std::time::{Duration, Instant, SystemTime};
use wefton_contracts::platform_policy_records::{
    ClockReconcileResult, ClockReconcileStatus, OperationClock,
};
use wefton_contracts::platform_records::{ClockEvidence, PlatformScope};
use wefton_contracts::platform_tree_records::ProcessTreeIdentity;
use wefton_contracts::steer::{SteerOutcome, SteerRequest};
use wefton_contracts::turn_contract::*;
use wefton_execution_ports::clock::ClockPort;
use wefton_execution_ports::process::{GitRunPort, ProcessPort};
use wefton_execution_ports::runner_host::RunnerHostPort;
use wefton_execution_ports::transport::{RuntimeOpenRequest, RuntimeWriteAccess, TransportPort};
use wefton_feature_ports::agents::{AgentLockHandle, AgentLockRequest, AgentService};
use wefton_feature_ports::compose::{
    BoundService, ServiceGraph, ServiceSlot, bind_service, open_service_graph, service_graph,
    service_handles,
};
use wefton_feature_ports::intake::{EffectAuthorization, EffectEvidence, EffectScope};
use wefton_feature_ports::lifecycle::LifecycleService;
use wefton_feature_ports::messages::MessageRecovery;
use wefton_feature_ports::projects::ProjectService;
use wefton_feature_ports::usage::{
    AdmissionToken, PreTurnAdmission, TurnReservation, TurnReservationRequest, UsageService,
};
use wefton_foundation::core_error::{JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{
    AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, InsertRecord, LockOptions,
    StatePorts, StorePort, StoredRecord, VersionedPatch,
};

/// Ticks the controllable clock advances while the agent lock is held (K)
/// and after its release (M). The fixture policy interval is
/// `FIXTURE_HEARTBEAT_S`, so one tick is exactly one heartbeat interval of
/// clock time; each in-lock tick enables exactly one dispatch-loop offer.
const K_TICKS_IN_LOCK: usize = 2;
const M_TICKS_AFTER_RELEASE: usize = 3;
const FIXTURE_HEARTBEAT_S: u64 = 1;
const TICK_MS: u64 = FIXTURE_HEARTBEAT_S * 1000;

/// Clock whose elapsed time only moves when the test advances it, so the
/// production clock ticker never fires on its own: every `turn.alive` line in
/// this test comes from a test-driven tick consumed by the dispatch loop's
/// own `elapsed >= next_heartbeat` path, which offers only when the
/// production `heartbeat_s` wiring enables it. Installed as the coordinator
/// clock, the same input production uses for the real ticker.
struct FixtureClock {
    calls: AtomicU64,
    extra_ms: AtomicU64,
}

impl FixtureClock {
    fn advance(&self, ms: u64) {
        self.extra_ms.fetch_add(ms, Ordering::SeqCst);
    }
}

impl ClockPort for FixtureClock {
    fn now(&self) -> SystemTime {
        SystemTime::UNIX_EPOCH
    }
    fn sleep(&self, _: u64) {
        panic!("dispatch must wait for channel activity, not sleep");
    }
    fn deadline_after(&self, remaining: Duration) -> Option<Instant> {
        deadline_support::deadline_after(remaining)
    }
    fn reconcile_clock(
        &self,
        operation: &OperationClock,
    ) -> Result<ClockReconcileResult, WeftonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(ClockReconcileResult {
            interface_revision: operation.interface_revision.clone(),
            schema_version: operation.schema_version,
            request_id: operation.request_id.clone(),
            scope: operation.scope.clone(),
            reason_code: String::new(),
            status: ClockReconcileStatus::WithinDeadline,
            remaining_ms: operation.remaining_ms,
            elapsed_awake_ms: operation
                .elapsed_awake_ms
                .saturating_add(self.extra_ms.load(Ordering::SeqCst)),
            elapsed_suspend_ms: operation.elapsed_suspend_ms,
            clock_evidence: ClockEvidence::Verified,
            evidence_ref: None,
        })
    }
}

/// Transport that accepts the turn, emits one progress event, then holds the
/// turn open until the ticker has driven `K_TICKS_IN_LOCK` recorded
/// heartbeats so the dispatch loop cannot drain before the paced ticks land.
/// The hold is bounded: on timeout (heartbeat broken) it completes anyway so
/// `host_turn::run` returns and the test fails at the in-lock count instead
/// of hanging.
#[derive(Default)]
struct FixtureTransport {
    overflow: bool,
    runtime: Option<&'static str>,
    #[cfg(unix)]
    refusal: Option<RetirementRefusal>,
}

impl FixtureTransport {
    fn completed(request: &TurnRequest) -> TurnResult {
        TurnResult {
            failure_class: None,
            failure_detail: None,
            failure_retry_after_ms: None,
            quota_windows: Vec::new(),
            refusals: Vec::new(),
            ok: true,
            status: TurnStatus::Completed,
            reply: Some("answer".into()),
            reason: None,
            turn_id: request.turn_id.clone(),
            runtime_session_id: request.runtime_session_id.clone(),
            request_message_ids: request.prompt_member_ids.clone(),
            addressed_message_ids: vec![request.message_id.clone()],
            duration_ms: 73,
            exit_code: Some(0),
            os_error_code: None,
            cleanup: CleanupStatus::VerifiedStopped,
            usage: None,
        }
    }

    fn event(request: &TurnRequest, kind: TurnEventKind) -> TurnEvent {
        TurnEvent {
            turn_id: request.turn_id.clone(),
            runtime_session_id: request.runtime_session_id.clone(),
            request_message_ids: request.prompt_member_ids.clone(),
            observed_at: SystemTime::UNIX_EPOCH,
            event: kind,
        }
    }
}

/// Fixture data dir for the host-turn entry test. Nothing is ever written
/// there (the store is in-memory), but lock paths derived from it must satisfy
/// the absolute-path check on every platform -- `/fixture/...` is not
/// absolute on Windows, where an absolute path needs a drive prefix.
fn fixture_data_dir() -> std::path::PathBuf {
    #[cfg(windows)]
    {
        std::path::PathBuf::from("C:\\fixture\\winknown-06-heartbeat-entry")
    }
    #[cfg(not(windows))]
    {
        std::path::PathBuf::from("/fixture/winknown-06-heartbeat-entry")
    }
}

impl TransportPort for FixtureTransport {
    fn runtime_id(&self) -> Option<&str> {
        Some(self.runtime.unwrap_or("runtime.r"))
    }
    fn open_runtime(&self, _: &RuntimeOpenRequest) -> Result<String, WeftonError> {
        panic!("unexpected open");
    }
    fn send_turn(
        &self,
        _: &TurnRequest,
        _: &mut dyn FnMut(TurnEvent),
    ) -> Result<TurnResult, WeftonError> {
        panic!("host turns always send with acceptance");
    }
    fn send_turn_with_acceptance(
        &self,
        request: &TurnRequest,
        on_accept: &mut dyn FnMut(&str) -> Result<(), WeftonError>,
        on_event: &mut dyn FnMut(TurnEvent),
    ) -> Result<TurnResult, WeftonError> {
        on_accept("runtime-turn")?;
        if self.overflow {
            return Ok(TurnResult {
                ok: false,
                status: TurnStatus::Failed,
                reply: None,
                reason: Some("context_too_long".into()),
                ..Self::completed(request)
            });
        }
        #[cfg(unix)]
        if let Some(refusal) = &self.refusal {
            let contents = refusal.after.unwrap_or("unreadable\n");
            wefton_testkit::exec_fixture::write_atomic(&refusal.catalogue, contents.as_bytes())
                .unwrap();
            return Ok(TurnResult {
                ok: false,
                status: TurnStatus::Failed,
                reply: None,
                reason: Some("model_not_found".into()),
                failure_class: Some(wefton_contracts::turn_contract::FailureClass::ModelNotFound),
                failure_detail: Some(
                    "The model old-model does not exist or you do not have access to it".into(),
                ),
                ..Self::completed(request)
            });
        }
        on_event(Self::event(
            request,
            TurnEventKind::Progress {
                detail: JsonValue::Null,
            },
        ));
        let _ = crate::turn_dispatch::wait_for_emitted_heartbeats(
            "a1",
            K_TICKS_IN_LOCK,
            Duration::from_secs(10),
        );
        on_event(Self::event(
            request,
            TurnEventKind::Completed {
                reply: "answer".into(),
            },
        ));
        Ok(Self::completed(request))
    }
    fn steer(&self, _: &SteerRequest) -> Result<SteerOutcome, WeftonError> {
        panic!("unexpected steer");
    }
    fn interrupt(&self, _: &CancellationRequest) -> Result<TurnResult, WeftonError> {
        panic!("unexpected interrupt");
    }
    fn resume_runtime(&self, _: &str, _: &RuntimeOpenRequest) -> Result<String, WeftonError> {
        panic!("unexpected resume");
    }
    fn drain(&self, _: &CloseRequest) -> CloseResult {
        panic!("unexpected drain");
    }
}

#[path = "host_turn_tests/ports.rs"]
pub(super) mod ports;
use ports::*;

fn obligations(held: &wefton_foundation::redact::HeldValueRegistry) -> Vec<AuditObligation> {
    let key = "audit.obligation/74657374";
    let event = wefton_state_ports::audit::sanitize_audit_event(
        "agent:a1",
        wefton_policy_rules::rbac::SESSION_RUN_ACTION,
        &JsonValue::String("p1".into()),
        &JsonValue::Null,
        &JsonValue::Object(BTreeMap::from([(
            "outboxKey".into(),
            JsonValue::String(key.into()),
        )])),
        held,
    )
    .unwrap();
    vec![AuditObligation {
        key: key.into(),
        after_seq: 0,
        event,
    }]
}

fn continuity_record_for(runtime: &str) -> crate::continuity::RuntimeSessionRecord {
    crate::continuity::RuntimeSessionRecord {
        role_prompt_sent: true,
        transport: runtime.into(),
        runtime_session_id: "runtime-s1".into(),
        plugin_version: Some("v1".into()),
        model: None,
        effort: None,
        write_access: RuntimeWriteAccess::Read,
        cwd: "/workspace".into(),
        instructions_digest: "digest".into(),
        updated_at: "2026-11-17T00:00:00.000Z".into(),
    }
}

fn seed_message(store: &turn_context_tests::FakeStore) {
    use wefton_contracts::proto_envelope::Envelope;
    use wefton_contracts::proto_vocab::{MessagePriority, MessageType};

    let message = Envelope {
        schema_version: "1.0".into(),
        message_id: "m1".into(),
        project_id: "p1".into(),
        from: "leader".into(),
        to: "a1".into(),
        message_type: MessageType::Question,
        body: BTreeMap::from([("text".into(), JsonValue::String("fixture prompt".into()))]),
        idempotency_key: "m1".into(),
        task_id: None,
        thread_id: None,
        correlation_id: None,
        priority: MessagePriority::Normal,
        response_required: true,
        context_policy: None,
    };
    let mut fields =
        wefton_messages::msg_send::message_fields(&message, 1, "1970-01-01T00:00:00.000Z");
    fields.insert("delivery_state".into(), JsonValue::String("ROUTED".into()));
    store
        .insert(
            "messages",
            &InsertRecord {
                id: "m1".into(),
                fields,
            },
        )
        .unwrap();
}

fn bind_message_service(
    services: &Arc<wefton_feature_ports::compose::ServiceHandles>,
    state: Arc<dyn StatePorts>,
    clock: Arc<dyn ClockPort>,
) {
    use wefton_messages::{message_service, msg_query, msg_send, task_lifecycle, wait_events};

    let tasks = task_lifecycle::task_lifecycle(
        state.clone(),
        services.clone(),
        services.clone(),
        clock.clone(),
    );
    let query = msg_query::message_query(state.clone(), services.clone(), services.clone());
    let sender = msg_send::message_sender(
        state.clone(),
        services.clone(),
        tasks.clone(),
        clock.clone(),
    );
    let waiter = wait_events::event_waiter(
        state.clone(),
        services.clone(),
        query.clone(),
        clock.clone(),
    );
    let settlement =
        wefton_messages::tasks_messages::recovery_settlement::production_settlement(state, clock);
    let messages = message_service::message_service_facade(
        sender,
        query,
        tasks,
        waiter,
        settlement,
        services.clone(),
    );
    bind_service(services, BoundService::Messages(Arc::new(messages))).unwrap();
}

#[test]
fn quota_preparation_and_launch_use_the_same_agent_and_turn() {
    let mut graph = service_graph(1).unwrap();
    let AdmittedHost { usage, ready, .. } = admitted_host(&mut graph, "leader");
    let work = &ready.admitted.work;
    assert_eq!(usage.agent_id, work.agent_id);
    assert_eq!(
        Some(usage),
        wefton_contracts::usage_records::UsageTurn::from_work(work)
    );
}

pub(super) struct AdmittedHost {
    usage: wefton_contracts::usage_records::UsageTurn,
    pub(super) ready: super::host_admission::Ready,
    pub(super) coordinator: super::SessionCoordinator,
    fixture_clock: Arc<FixtureClock>,
    pub(super) released: Arc<AtomicUsize>,
    pub(super) evidence: EffectEvidence,
    #[cfg(unix)]
    wake_claim: Option<wefton_contracts::stall_zero::DispatchClaimV1>,
}

fn admitted_host(graph: &mut ServiceGraph, role: &'static str) -> AdmittedHost {
    admitted_host_with_model(graph, role, None, None, false)
}

fn admitted_host_with_model(
    graph: &mut ServiceGraph,
    role: &'static str,
    model: Option<&str>,
    models: Option<Arc<dyn wefton_feature_ports::models::ModelService>>,
    wake: bool,
) -> AdmittedHost {
    admitted_host_full(graph, role, model, models, wake, "runtime.r", None)
}

pub(super) fn admitted_host_full(
    graph: &mut ServiceGraph,
    role: &'static str,
    model: Option<&str>,
    models: Option<Arc<dyn wefton_feature_ports::models::ModelService>>,
    wake: bool,
    runtime: &'static str,
    fs: Option<Arc<dyn wefton_state_ports::filesystem::FilesystemPort>>,
) -> AdmittedHost {
    let message = if wake {
        "stall-event:wake-fixture"
    } else {
        "m1"
    };
    let state = Arc::new(FixtureState {
        store: FixtureStore {
            inner: turn_context_tests::FakeStore::default(),
        },
        audit: FixtureAudit,
        filesystem: fs.unwrap_or_else(|| Arc::new(FixtureFs)),
        credentials: FixtureCred,
    });
    let held = Arc::new(wefton_foundation::redact::held_value_registry());
    let run_context = crate::session_command::run_context::RunContext {
        project_id: "p1".into(),
        agent_id: "a1".into(),
        runtime_plugin_id: runtime.into(),
        actor: "agent:a1".into(),
        model: model.map(str::to_owned),
        ignore_quota: false,
    };
    crate::session_command::run_context::persist(&state.store, "s1", &run_context).unwrap();
    crate::session_command::runtime_binding::bind(state.as_ref(), "p1", "s1", "runtime-s1")
        .unwrap();
    let mut record = continuity_record_for(runtime);
    record.model = model.map(str::to_owned);
    record.effort = model.map(|_| "high".to_owned());
    state
        .store
        .inner
        .insert(
            &crate::continuity::runtime_sessions_collection(),
            &InsertRecord {
                id: "a1".into(),
                fields: crate::continuity::record_to_fields(&record),
            },
        )
        .unwrap();
    state
        .store
        .inner
        .insert(
            "projects",
            &InsertRecord {
                id: "p1".into(),
                fields: BTreeMap::new(),
            },
        )
        .unwrap();
    seed_message(&state.store.inner);
    let released = Arc::new(AtomicUsize::new(0));
    let services = Arc::new(service_handles(graph));
    bind_service(
        &services,
        BoundService::Agents(Arc::new(FixtureAgents {
            released: released.clone(),
            role,
            runtime: Some(runtime),
        })),
    )
    .unwrap();
    bind_service(&services, BoundService::Projects(Arc::new(FixtureProjects))).unwrap();
    bind_service(
        &services,
        BoundService::Usage(Arc::new(FixtureUsage {
            runtime: Some(runtime),
        })),
    )
    .unwrap();
    bind_service(&services, BoundService::Effects(Arc::new(FixtureEffects))).unwrap();
    if let Some(models) = &models {
        bind_service(&services, BoundService::Models(models.clone())).unwrap();
    }
    let unused = graph_support::owner();
    for (slot, stub) in graph_support::bindings(&unused) {
        if slot == ServiceSlot::Models && models.is_some() {
            continue;
        }
        if matches!(
            slot,
            ServiceSlot::Agents
                | ServiceSlot::Projects
                | ServiceSlot::Usage
                | ServiceSlot::Effects
                | ServiceSlot::Messages
        ) {
            continue;
        }
        bind_service(&services, stub).unwrap();
    }
    let fixture_clock = Arc::new(FixtureClock {
        calls: AtomicU64::new(0),
        extra_ms: AtomicU64::new(0),
    });
    let clock: Arc<dyn ClockPort> = fixture_clock.clone();
    bind_message_service(&services, state.clone(), clock.clone());
    open_service_graph(graph, &graph_support::deadline()).unwrap();
    let resources: Arc<dyn Fn() -> String + Send + Sync> = Arc::new(|| "fixture".into());
    let lifecycle: Arc<dyn LifecycleService> = Arc::new(FixtureLifecycle { revision: 0 });
    let lifecycle_clocks: Arc<dyn wefton_feature_ports::lifecycle_events::LifecycleClocks> =
        Arc::new(host_input_tests::ClockOwner {
            initial: turn_context_tests::clock(),
            calls: AtomicUsize::new(0),
            budget: AtomicU64::new(0),
            refuse: false,
        });
    let coordinator = crate::session_command::SessionCoordinator {
        stall_zero: false,
        resource_ports: Default::default(),
        _store: state.clone() as Arc<dyn StatePorts>,
        _data_dir: fixture_data_dir(),
        _resources: resources,
        _held: held.clone(),
        _clock: clock.clone(),
        _platform_scope: PlatformScope {
            os: "linux".into(),
            user_identity: "fixture-user".into(),
            data_dir_identity: "fixture-data-dir".into(),
            project_id: Some("p1".into()),
        },
        _running_hosts: Arc::new(Mutex::new(
            crate::session_command::running_host::Registry::default(),
        )),
        intent_started: Default::default(),
        pending_read_notices: Default::default(),
        intent_cursor: Default::default(),
        _transports: vec![Arc::new(FixtureTransport {
            overflow: false,
            runtime: Some(runtime),
            #[cfg(unix)]
            refusal: None,
        }) as Arc<dyn TransportPort>],
        _retained_backend: None,
        _retained_planner: None,
        _process: Arc::new(FixtureProcess) as Arc<dyn ProcessPort>,
        _git_run: Arc::new(FixtureGit) as Arc<dyn GitRunPort>,
        _child_env: BTreeMap::new(),
        _runner_host: Arc::new(FixtureRunner) as Arc<dyn RunnerHostPort>,
        _skill_folders: None,
        _brief_guard: None,
        _l1_staging: None,
        _l1_prompt_override: None,
        _mod_store: None,
        _lifecycle: lifecycle,
        _lifecycle_clocks: lifecycle_clocks,
        _messages: Arc::new(FixtureMessages) as Arc<dyn MessageRecovery>,
        _services: services.clone(),
        native_standalone: false,
    };
    let scope = EffectScope {
        project_id: Some("p1".into()),
        task_id: None,
        workspace_root: None,
        workspace_identity: None,
        resource: Some("a1".into()),
        runtime_id: Some(runtime.into()),
        plugin_id: None,
        run_id: Some("run".into()),
    };
    let evidence = EffectEvidence {
        decision_id: "decision".into(),
        principal: "agent:a1".into(),
        operation: wefton_policy_rules::rbac::SESSION_RUN_ACTION.into(),
        scope: scope.clone(),
        authorization_revision: 1,
    };
    let stop_owner = FixtureLifecycle { revision: 0 };
    let effects = FixtureEffects;
    let usage_admission =
        crate::turn_admission::UsageTurnAdmission::new(services.clone(), clock.clone());
    let pool = wefton_contracts::model_ids::SeatPool::new(runtime, None, model, None);
    #[cfg(unix)]
    let wake_claim = wake.then(|| retirement_wake_claim(&state.store));
    let host = crate::session_command::turn_context::HostAdmissionInput {
        lock_store: &state.store,
        project_store: &state.store,
        project: "p1",
        agent: "a1",
        runtime,
        pool: pool.clone(),
        run: "run",
        session: "s1",
        turn: "t1",
        message,
        task_ids: &[],
        actor: "agent:a1",
        model: model.map(str::to_owned),
        ignore_quota: false,
        cancel_revision: 0,
        continuity: Some(&record),
        clock: turn_context_tests::clock(),
        stop_owner: &stop_owner,
        admission: &usage_admission,
        reserved: &|_| {},
        effects: &effects,
        capability_probe: &|_| Ok(Vec::new()),
        evidence: &evidence,
        scope: &scope,
        obligations: &obligations(&held),
    };
    let usage = host.usage_turn();
    assert_eq!(
        Some(usage.agent_id.as_str()),
        host.actor.strip_prefix("agent:")
    );
    let admitted = crate::session_command::turn_context::admit_host(host, &mut || Ok(())).unwrap();
    let ready = crate::session_command::host_admission::Ready {
        _rest_trial: None,
        pool,
        runtime_labels: Default::default(),
        instructions: None,
        admitted,
        review: None,
        clock: turn_context_tests::clock(),
        snapshot: None,
        context_decision: crate::session_command::host_context::decide(
            false, None, None, None, None,
        ),
        explicit_context: None,
        repair_resume: false,
        context_message: None,
        obligations: Vec::new(),
        send_boundary: Arc::default(),
        routed_message: None,
        model_choice: Default::default(),
        conversation_restarted: None,
        continuity_fallback_reason: None,
    };
    AdmittedHost {
        usage,
        ready,
        coordinator,
        fixture_clock,
        released,
        evidence,
        #[cfg(unix)]
        wake_claim,
    }
}

/// One more turn of a live fixture conversation: inserts its message and
/// admits it through the same production admission the first turn took.
/// The runner owns the launch steps production runs before admission
/// (runtime open, binding, continuity record); each turn is its own run,
/// like one `session run` per turn. Only the Linux border rig drives it.
#[cfg(target_os = "linux")]
pub(super) struct NextTurn<'a> {
    pub(super) agent: &'a str,
    pub(super) message: &'a str,
    pub(super) text: &'a str,
    pub(super) task_id: Option<&'a str>,
    pub(super) turn: &'a str,
    pub(super) run: &'a str,
    pub(super) session: &'a str,
    pub(super) runtime: &'a str,
    pub(super) model: Option<&'a str>,
    pub(super) task_ids: &'a [String],
    /// A first turn of a new conversation: production selects no
    /// continuity for it, so neither does the admission.
    pub(super) fresh: bool,
}

#[cfg(target_os = "linux")]
pub(super) fn seed_text_message(
    store: &dyn StorePort,
    next: &NextTurn<'_>,
) -> Result<(), WeftonError> {
    use wefton_contracts::proto_envelope::Envelope;
    use wefton_contracts::proto_vocab::{MessagePriority, MessageType};

    let message = Envelope {
        schema_version: "1.0".into(),
        message_id: next.message.into(),
        project_id: "p1".into(),
        from: "leader".into(),
        to: next.agent.into(),
        message_type: MessageType::Question,
        body: BTreeMap::from([("text".into(), JsonValue::String(next.text.into()))]),
        idempotency_key: next.message.into(),
        task_id: None,
        thread_id: None,
        correlation_id: None,
        priority: MessagePriority::Normal,
        response_required: true,
        context_policy: None,
    };
    let mut fields =
        wefton_messages::msg_send::message_fields(&message, 1, "1970-01-01T00:00:00.000Z");
    fields.insert("delivery_state".into(), JsonValue::String("ROUTED".into()));
    if let Some(task) = next.task_id {
        fields.insert("task_id".into(), JsonValue::String(task.into()));
        fields.insert("type".into(), JsonValue::String("TASK_ASSIGN".into()));
    }
    if store.get("messages", next.message).unwrap().is_some() {
        // The first message is seeded by the fixture; the turn re-addresses
        // it with its own text before admission reads it.
        store
            .update("messages", next.message, None, &mut |row| {
                row.fields = fields.clone();
                Ok(None)
            })
            .unwrap();
        return Ok(());
    }
    store
        .insert(
            "messages",
            &InsertRecord {
                id: next.message.into(),
                fields,
            },
        )
        .unwrap();
    Ok(())
}

#[cfg(target_os = "linux")]
pub(super) fn admit_next_turn(
    coordinator: &super::SessionCoordinator,
    next: &NextTurn<'_>,
) -> Result<
    (
        super::host_admission::Ready,
        wefton_feature_ports::intake::EffectEvidence,
    ),
    WeftonError,
> {
    let store = coordinator._store.project_store("p1")?;
    seed_text_message(store, next)?;
    let services = coordinator._services.clone();
    let clock = coordinator._clock.clone();
    let held = coordinator._held.clone();
    let scope = EffectScope {
        project_id: Some("p1".into()),
        task_id: None,
        workspace_root: None,
        workspace_identity: None,
        resource: Some(next.agent.into()),
        runtime_id: Some(next.runtime.into()),
        plugin_id: None,
        run_id: Some(next.run.into()),
    };
    let evidence = EffectEvidence {
        decision_id: "decision".into(),
        principal: format!("agent:{}", next.agent),
        operation: wefton_policy_rules::rbac::SESSION_RUN_ACTION.into(),
        scope: scope.clone(),
        authorization_revision: 1,
    };
    let stop_owner = FixtureLifecycle { revision: 0 };
    let effects = FixtureEffects;
    let usage_admission =
        crate::turn_admission::UsageTurnAdmission::new(services.clone(), clock.clone());
    let pool = wefton_contracts::model_ids::SeatPool::new(next.runtime, None, next.model, None);
    let continuity = if next.fresh {
        None
    } else {
        crate::continuity::get(store, next.agent)?.map(|(record, _)| record)
    };
    let actor = format!("agent:{}", next.agent);
    let host = crate::session_command::turn_context::HostAdmissionInput {
        lock_store: store,
        project_store: store,
        project: "p1",
        agent: next.agent,
        runtime: next.runtime,
        pool: pool.clone(),
        run: next.run,
        session: next.session,
        turn: next.turn,
        message: next.message,
        task_ids: next.task_ids,
        actor: &actor,
        model: next.model.map(str::to_owned),
        ignore_quota: false,
        cancel_revision: 0,
        continuity: continuity.as_ref(),
        clock: turn_context_tests::clock(),
        stop_owner: &stop_owner,
        admission: &usage_admission,
        reserved: &|_| {},
        effects: &effects,
        capability_probe: &|_| Ok(Vec::new()),
        evidence: &evidence,
        scope: &scope,
        obligations: &obligations(&held),
    };
    let usage = host.usage_turn();
    assert_eq!(
        Some(usage.agent_id.as_str()),
        host.actor.strip_prefix("agent:")
    );
    let admitted = crate::session_command::turn_context::admit_host(host, &mut || Ok(()))?;
    let ready = crate::session_command::host_admission::Ready {
        _rest_trial: None,
        pool,
        runtime_labels: Default::default(),
        instructions: None,
        admitted,
        review: None,
        clock: turn_context_tests::clock(),
        snapshot: None,
        context_decision: crate::session_command::host_context::decide(
            false, None, None, None, None,
        ),
        explicit_context: None,
        repair_resume: false,
        context_message: None,
        obligations: Vec::new(),
        send_boundary: Arc::default(),
        routed_message: None,
        model_choice: Default::default(),
        conversation_restarted: None,
        continuity_fallback_reason: None,
    };
    Ok((ready, evidence))
}

#[cfg(unix)]
struct RetirementPlanner(Option<&'static str>);

#[cfg(unix)]
impl crate::retained_plan::RetainedLaunchPlanner for RetirementPlanner {
    fn retired_model_fallback(&self, runtime: &str, model: &str) -> Option<String> {
        assert_eq!((runtime, model), ("runtime.r", "old-model"));
        self.0.map(str::to_owned)
    }
    fn updates(&self, _: &PlatformScope) -> Arc<dyn wefton_feature_ports::updates::UpdateService> {
        panic!("no install changes")
    }
    fn lease_request(
        &self,
        _: &crate::retained_plan::RetainedLaunchNeed<'_>,
    ) -> Result<wefton_contracts::platform_policy_records::LeaseRequest, WeftonError> {
        panic!("turn already opened")
    }
    fn spawn_request(
        &self,
        _: &crate::retained_plan::RetainedLaunchNeed<'_>,
        _: &dyn wefton_feature_ports::isolation::RetainedLaunchOwner,
    ) -> Result<wefton_contracts::platform_records::BackendSpawnRequest, WeftonError> {
        panic!("turn already opened")
    }
}

#[cfg(unix)]
struct RetirementRefusal {
    catalogue: std::path::PathBuf,
    after: Option<&'static str>,
}

#[cfg(unix)]
struct RuntimeCatalogue {
    executable: std::path::PathBuf,
    catalogue: std::path::PathBuf,
    reads: AtomicUsize,
    cached_revision: std::sync::atomic::AtomicU64,
}

#[cfg(unix)]
impl wefton_feature_ports::models::ModelService for RuntimeCatalogue {
    fn seat_model_catalog(
        &self,
        _: &str,
    ) -> Result<wefton_feature_ports::models::SeatModelCatalog, WeftonError> {
        Ok(wefton_feature_ports::models::SeatModelCatalog {
            revision: Some(self.cached_revision.load(Ordering::SeqCst)),
            offered: self
                .catalog()?
                .into_iter()
                .map(|row| wefton_contracts::launch_answer::CatalogRow {
                    namespace: row.runtime,
                    model: row.id,
                    cli_id: None,
                    efforts: row.efforts,
                })
                .collect(),
            ..Default::default()
        })
    }

    fn fresh_runtime_catalog(
        &self,
        runtime: &str,
    ) -> Option<wefton_feature_ports::models::FreshRuntimeCatalog> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        let output = wefton_testkit::command_from(&self.executable)
            .arg(&self.catalogue)
            .output()
            .unwrap();
        if !output.status.success() {
            return None;
        }
        let text = String::from_utf8(output.stdout).unwrap();
        Some(wefton_feature_ports::models::FreshRuntimeCatalog {
            ids: text.lines().map(str::to_owned).collect(),
            models: text
                .lines()
                .map(|model| wefton_feature_ports::models::SpawnCatalogEntry {
                    model: model.into(),
                    runtime: runtime.into(),
                    cli_id: Some(model.into()),
                    efforts: vec!["high".into()],
                    tier: None,
                })
                .collect(),
        })
    }

    fn catalog(&self) -> Result<Vec<wefton_feature_ports::models::CatalogEntry>, WeftonError> {
        Ok(vec![wefton_feature_ports::models::CatalogEntry {
            id: "old-model".into(),
            runtime: "runtime.r".into(),
            efforts: vec!["high".into()],
            cost_tier: wefton_feature_ports::models::CostTier::Unknown,
        }])
    }

    fn provider_identity(
        &self,
        _: &str,
    ) -> Result<wefton_feature_ports::models::CatalogEntry, WeftonError> {
        unreachable!()
    }
    fn route(&self, _: &str) -> Result<wefton_feature_ports::models::RoutePolicy, WeftonError> {
        unreachable!()
    }
    fn cost_policy(&self) -> Result<wefton_feature_ports::models::CostPolicy, WeftonError> {
        unreachable!()
    }
    fn sync(
        &self,
        _: &wefton_feature_ports::models::SyncRequest,
    ) -> Result<wefton_feature_ports::models::ModelSyncSummary, WeftonError> {
        unreachable!()
    }
    fn model_policy(&self, _: Option<&str>) -> Result<JsonValue, WeftonError> {
        unreachable!()
    }
}

#[cfg(unix)]
#[test]
fn tierflag_host_turn_replaces_retired_model_and_queues_one_notice() {
    retirement_case(true, Some("new-model"), true, false);
}

#[cfg(unix)]
#[test]
fn tierflag_host_turn_keeps_pins_when_no_follower_is_configured() {
    retirement_case(true, None, true, false);
}

#[cfg(unix)]
#[test]
fn tierflag_host_turn_checks_fresh_catalogue_before_any_change() {
    for retired in [false, true] {
        for named in [None, Some("new-model")] {
            for readable in [false, true] {
                retirement_case(retired, named, readable, false);
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn tierflag_host_turn_keeps_the_same_wake_obligation_for_model_repair() {
    retirement_case(false, None, true, true);
    retirement_case(true, Some("new-model"), true, true);
}

#[cfg(unix)]
fn retirement_wake_claim(store: &dyn StorePort) -> wefton_contracts::stall_zero::DispatchClaimV1 {
    use wefton_contracts::stall_zero::*;
    use wefton_state_ports::stall_zero::{
        DispatchLedger, EVENTS, WAKE_OBLIGATIONS, encode, insert,
    };
    let event_id = "wake-fixture";
    let dispatch_id = format!("wake:{event_id}");
    let deadline = 30_000;
    let ledger = DispatchLedger::new(store, "p1");
    let dispatch = DispatchV1 {
        project: "p1".into(),
        dispatch_id: dispatch_id.clone(),
        request_id: dispatch_id.clone(),
        intent_digest: dispatch_id.clone(),
        requester: "system:runner".into(),
        target: "agent:a1".into(),
        task_id: None,
        message_id: None,
        run_id: Some("run".into()),
        model: None,
        effort: None,
        parent_id: None,
        origin: DispatchOrigin::WakeObligation,
        grant_requirement: None,
        created_at: 0,
        admit_by: deadline,
        generation: 1,
        phase: DispatchPhase::Queued,
    };
    let wake = WakeObligationV1 {
        project: "p1".into(),
        event_id: event_id.into(),
        dispatch_id: "parent".into(),
        leader: "agent:a1".into(),
        prompt_ref: "prompt".into(),
        deadline,
        state: WakeState::Claimed {
            dispatch_id: dispatch_id.clone(),
            generation: 1,
        },
    };
    let event = ProjectEventV1 {
        event_id: event_id.into(),
        project_seq: 1,
        schema_version: 1,
        project: wake.project.clone(),
        observed_at: 0,
        kind: ProjectEventKind::Stall,
        audience: EventAudienceV1 {
            principals: vec![wake.leader.clone()],
            owner: true,
        },
        dispatch_id: Some(wake.dispatch_id.clone()),
        result_id: None,
        prompt_ref: Some(wake.prompt_ref.clone()),
    };
    store
        .insert(EVENTS, &encode(event_id, &event).unwrap())
        .unwrap();
    ledger
        .reserve(
            dispatch,
            vec![insert(WAKE_OBLIGATIONS, event_id, &wake).unwrap()],
        )
        .unwrap();
    let source = TurnSourceV1::Obligation {
        event_id: event_id.into(),
    };
    let running = ledger
        .compare_and_swap(
            &dispatch_id,
            1,
            &mut |snapshot| {
                snapshot.dispatch.phase = DispatchPhase::Running;
                snapshot.source = Some(source.clone());
                snapshot.lease_until = Some(deadline);
                Ok(())
            },
            Vec::new(),
        )
        .unwrap();
    DispatchClaimV1 {
        dispatch: running.dispatch,
        source,
    }
}

#[cfg(unix)]
fn retirement_case(retired: bool, named: Option<&'static str>, readable: bool, wake: bool) {
    use wefton_feature_ports::models::ModelService;
    use wefton_state_ports::{
        leader_inbox,
        stall_zero::{MODEL_RETIREMENT_HOLD, model_request_hold},
    };
    let fixture = wefton_testkit::TempDir::new("tierflag-runtime");
    let executable = fixture.as_ref().join("catalogue-program");
    let catalogue = fixture.as_ref().join("models");
    wefton_testkit::exec_fixture::write_executable(
        &executable,
        b"#!/bin/sh\nIFS= read -r first < \"$1\" || exit 1\n[ \"$first\" != unreadable ] || exit 1\nexec /bin/cat \"$1\"\n",
        0o700,
    )
    .unwrap();
    wefton_testkit::exec_fixture::write_atomic(&catalogue, b"old-model\nnew-model\n").unwrap();
    let models = Arc::new(RuntimeCatalogue {
        executable,
        catalogue: catalogue.clone(),
        reads: 0.into(),
        cached_revision: 1.into(),
    });
    assert_eq!(
        models.fresh_runtime_catalog("runtime.r").unwrap().models[0].model,
        "old-model"
    );

    let mut graph = service_graph(1).unwrap();
    let AdmittedHost {
        ready,
        mut coordinator,
        released,
        evidence,
        wake_claim,
        ..
    } = admitted_host_with_model(
        &mut graph,
        "leader",
        Some("old-model"),
        Some(models.clone()),
        wake,
    );
    coordinator._transports = vec![Arc::new(FixtureTransport {
        overflow: false,
        runtime: None,
        refusal: Some(RetirementRefusal {
            catalogue,
            after: readable.then_some(if retired {
                "new-model\n"
            } else {
                "old-model\nnew-model\n"
            }),
        }),
    })];
    coordinator._retained_planner = Some(Arc::new(RetirementPlanner(named)));
    let store = coordinator._store.project_store("p1").unwrap();
    let original_message = store.get("messages", "m1").unwrap().unwrap();
    let original_seat = store
        .insert(
            "agents",
            &InsertRecord {
                id: "a1".into(),
                fields: [
                    (
                        "runtimePluginId".into(),
                        JsonValue::String("runtime.r".into()),
                    ),
                    ("modelId".into(), JsonValue::String("old-model".into())),
                    ("effort".into(), JsonValue::String("high".into())),
                ]
                .into(),
            },
        )
        .unwrap()
        .value;
    store
        .insert(
            leader_inbox::LEADER_RECORD,
            &InsertRecord {
                id: "p1".into(),
                fields: [("leaderId".into(), JsonValue::String("office-holder".into()))].into(),
            },
        )
        .unwrap();
    let original = leader_inbox::Notice {
        id: "already-queued".into(),
        kind: "fixture".into(),
        agent: "a1".into(),
        text: "Earlier notice".into(),
        at_ms: 0,
    };
    let AuditedChange::Insert { collection, record } =
        leader_inbox::enqueue(store, "p1", original).unwrap()
    else {
        panic!("fixture inbox must start empty");
    };
    store.insert(&collection, &record).unwrap();
    let mut request = host_input_tests::request();
    request.actor = Some(evidence.principal.clone());
    request.project = Some("p1".into());
    request.model = Some("old-model".into());
    request.effort = Some("high".into());
    let error = super::host_agent_lock::with_agent_lock(
        &FixtureAgents {
            released,
            role: "leader",
            runtime: None,
        },
        "p1",
        "a1",
        424242,
        |fence| {
            super::host_turn::run(
                &coordinator,
                &request,
                &ready,
                "runtime-s1",
                &evidence,
                fence,
                wake_claim.as_ref(),
                None,
                false,
                "none",
                #[cfg(all(windows, target_arch = "x86_64"))]
                None,
            )
        },
    )
    .unwrap_err();
    let retired = retired && readable;
    let switched = retired && named.is_some();
    assert_eq!(
        error.details.get("failure_class"),
        Some(&JsonValue::String("model_not_found".into())),
        "{error:?}"
    );
    assert_eq!(models.reads.load(Ordering::SeqCst), 2, "{error:?}");
    let agent = store.get("agents", "a1").unwrap().unwrap();
    assert_eq!(
        agent.fields["modelId"],
        JsonValue::String(if switched { "new-model" } else { "old-model" }.into())
    );
    assert_eq!(agent.fields["effort"], JsonValue::String("high".into()));
    if retired {
        use super::seat_start::{SeatStartCheck, SeatStartMode, can_seat_start_now};
        use wefton_feature_ports::sessions::SeatStartStatus;

        let seat = JsonValue::Object(agent.fields.clone());
        let answer = || {
            can_seat_start_now(
                &coordinator,
                &SeatStartCheck {
                    project_id: "p1",
                    agent_id: "a1",
                    agent: &seat,
                    model_override: None,
                    effort_override: None,
                    ignore_quota: false,
                    check_login: false,
                    mode: SeatStartMode::ReadOnly,
                    replayed: false,
                },
                None,
            )
            .unwrap()
        };
        if switched {
            assert_eq!(answer(), SeatStartStatus::CanStart);
        } else {
            let held = answer();
            assert!(
                matches!(held, SeatStartStatus::Cannot { ref code, .. } if code == "model_retirement_hold"),
                "{held:?}"
            );
            models.cached_revision.store(2, Ordering::SeqCst);
            assert_eq!(answer(), SeatStartStatus::CanStart);
        }
    }
    if let Some(claim) = wake_claim {
        use wefton_contracts::stall_zero::{DispatchPhase, WakeObligationV1, WakeState};
        use wefton_state_ports::stall_zero::{
            DispatchLedger, WAKE_OBLIGATIONS, decode, model_dispatch_admit_by,
        };
        let ledger = DispatchLedger::new(store, "p1");
        let queued = ledger
            .read_liveness_snapshot(&claim.dispatch.dispatch_id)
            .unwrap()
            .unwrap();
        assert_eq!(queued.dispatch.phase, DispatchPhase::Queued);
        assert_eq!(queued.dispatch.request_id, claim.dispatch.request_id);
        assert_eq!(queued.dispatch.generation, claim.dispatch.generation + 1);
        assert!(ledger.end(&claim.dispatch.dispatch_id).unwrap().is_none());
        let row = store
            .get(WAKE_OBLIGATIONS, "wake-fixture")
            .unwrap()
            .unwrap();
        let wake: WakeObligationV1 = decode(&row).unwrap();
        assert_eq!(
            wake.state,
            WakeState::Claimed {
                dispatch_id: queued.dispatch.dispatch_id.clone(),
                generation: queued.dispatch.generation
            }
        );
        assert_eq!(
            model_dispatch_admit_by(store, &queued.dispatch)
                .unwrap()
                .is_some(),
            switched
        );
        return;
    }
    let message = store.get("messages", "m1").unwrap().unwrap();
    assert_eq!(
        message.fields["delivery_state"],
        JsonValue::String("QUEUED".into())
    );
    for key in ["idempotency_key", "seq", "queued_at", "from", "to"] {
        assert_eq!(
            message.fields.get(key),
            original_message.fields.get(key),
            "{key}"
        );
    }
    assert_eq!(message.id, original_message.id);
    assert_eq!(model_request_hold(&agent, &message).is_none(), switched);
    assert_eq!(
        agent.fields.contains_key(MODEL_RETIREMENT_HOLD),
        retired && !switched
    );
    if !retired {
        assert_eq!(agent.fields, original_seat.fields);
        assert!(error.message.contains("Check the plan or sign-in"));
        assert!(
            error
                .message
                .contains("does not exist or you do not have access")
        );
    } else {
        assert!(
            error
                .message
                .contains("agent set-model a1 --model new-model")
        );
    }

    let (notices, overflow) = leader_inbox::peek(store, "p1");
    assert_eq!((notices.len(), overflow), (2, 0));
    assert_eq!(notices[0].id, "already-queued");
    assert!(
        notices[1].text.contains("已排入佇列"),
        "{}",
        notices[1].text
    );
    let copies = store
        .list("messages", &|row| {
            row.fields.get("to") == Some(&JsonValue::String("leader".into()))
        })
        .unwrap();
    let [copy] = copies.as_slice() else {
        panic!("one copy for request sender: {copies:?}");
    };
    let JsonValue::Object(body) = &copy.fields["body"] else {
        panic!("notice body missing");
    };
    assert_eq!(body["text"], JsonValue::String(notices[1].text.clone()));
    assert_eq!(body["inReplyTo"], JsonValue::String(message.id));
}

#[test]
fn route_send_once_replay_preserves_the_first_archived_notice() {
    let mut graph = service_graph(1).unwrap();
    let host = admitted_host(&mut graph, "worker");
    let c = &host.coordinator;
    let store = c._store.project_store("p1").unwrap();
    store
        .insert(
            wefton_state_ports::leader_inbox::LEADER_RECORD,
            &InsertRecord {
                id: "p1".into(),
                fields: [("leaderId".into(), JsonValue::String("leader".into()))].into(),
            },
        )
        .unwrap();
    let send = |text: &str| {
        crate::route_notices::send_once(
            c._store.as_ref(),
            c._services.as_ref(),
            "p1",
            "a1",
            "route-held:p1:a1".into(),
            [("text".into(), JsonValue::String(text.into()))].into(),
        )
        .unwrap()
    };
    let to_leader =
        |row: &StoredRecord| row.fields.get("to") == Some(&JsonValue::String("leader".into()));
    assert!(send("First hold"));
    let rows = store.list("messages", &to_leader).unwrap();
    let [first] = rows.as_slice() else {
        panic!("{rows:?}")
    };
    assert!(send("Changed hold"));
    assert_eq!(
        store.list("messages", &to_leader).unwrap()[0].fields,
        first.fields
    );
    store
        .insert(
            "messages-archive",
            &InsertRecord {
                id: first.id.clone(),
                fields: first.fields.clone(),
            },
        )
        .unwrap();
    store
        .delete("messages", &first.id, Some(first.version))
        .unwrap();
    assert!(send("Second change"));
    assert!(store.list("messages", &to_leader).unwrap().is_empty());
    assert_eq!(
        store
            .get("messages-archive", &first.id)
            .unwrap()
            .unwrap()
            .fields,
        first.fields
    );
}

#[test]
fn send_worker_spawn_failure_refunds_and_requeues() {
    let mut graph = service_graph(1).unwrap();
    let AdmittedHost {
        mut ready,
        coordinator,
        released,
        evidence,
        ..
    } = admitted_host(&mut graph, "leader");
    let release = super::host_admission::AdmissionRelease::new(
        &coordinator,
        &evidence.principal,
        Some("m1".into()),
    );
    release.reserve(&ready.admitted.admission);
    ready.send_boundary = release.boundary();

    let mut request = host_input_tests::request();
    request.actor = Some(evidence.principal.clone());
    request.project = Some("p1".into());

    // The fixture starts its heartbeat writer first, then the send worker.
    crate::turn_dispatch::worker::FAIL_ON_SPAWN.set(2);
    let error = super::host_agent_lock::with_agent_lock(
        &FixtureAgents {
            released,
            role: "leader",
            runtime: None,
        },
        "p1",
        "a1",
        424242,
        |fence| {
            super::host_turn::run(
                &coordinator,
                &request,
                &ready,
                "runtime-s1",
                &evidence,
                fence,
                None,
                None,
                false,
                "none",
                #[cfg(all(windows, target_arch = "x86_64"))]
                None,
            )
            .map_err(|error| release.reject(error))
        },
    )
    .unwrap_err();

    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("turn_supervision_start_failed".into()))
    );
    assert_eq!(
        error.details.get("send_state"),
        Some(&JsonValue::String("not_sent".into()))
    );
    assert_eq!(
        error.details.get("refund_applied"),
        Some(&JsonValue::Bool(true))
    );
    assert!(
        !error.details.contains_key("route_release_failed"),
        "{error:?}"
    );
    assert_eq!(ready.send_boundary.load(Ordering::Acquire), 2);
    let message = coordinator
        ._store
        .store()
        .get("messages", "m1")
        .unwrap()
        .unwrap();
    assert_eq!(
        message.fields["delivery_state"],
        JsonValue::String("QUEUED".into())
    );
}

#[test]
fn host_turn_run_offers_heartbeats_into_dispatch() {
    let mut graph = service_graph(1).unwrap();
    let AdmittedHost {
        ready,
        coordinator,
        fixture_clock,
        released,
        evidence,
        ..
    } = admitted_host(&mut graph, "leader");
    let mut request = host_input_tests::request();
    request.actor = Some("agent:a1".into());
    request.project = Some("p1".into());
    crate::turn_dispatch::clear_emitted_heartbeats();
    use crate::turn_dispatch::worker::{WAIT_PROBE, WaitProbe, WaitStage};
    let (shutdown, observed) = std::sync::mpsc::channel();
    let mut offered = None;
    WAIT_PROBE.set(Some(WaitProbe {
        recheck_ms: 50,
        observe: Box::new(move |stage| match stage {
            WaitStage::BeforeOffer(mailbox) => offered = Some(Arc::clone(mailbox)),
            WaitStage::WriterWait => {
                shutdown
                    .send(offered.take().expect("writer received a heartbeat"))
                    .unwrap();
            }
            _ => {}
        }),
    }));
    let outcome = crate::session_command::host_agent_lock::with_agent_lock(
        &FixtureAgents {
            released: released.clone(),
            role: "leader",
            runtime: None,
        },
        "p1",
        "a1",
        424242,
        |fence| {
            std::thread::scope(|scope| {
                // Ticker driver: each advance enables exactly one
                // dispatch-loop offer; the next advance waits for the
                // matching recorded line, so offers never overwrite each
                // other in the single-slot mailbox. Stops on timeout without
                // asserting; the main thread below owns every assertion.
                let ticker = scope.spawn(|| {
                    for want in 1..=K_TICKS_IN_LOCK {
                        fixture_clock.advance(TICK_MS);
                        if !crate::turn_dispatch::wait_for_emitted_heartbeats(
                            "a1",
                            want,
                            Duration::from_secs(10),
                        ) {
                            break;
                        }
                    }
                });
                let (result, closed, unsettled) = super::host_turn::run(
                    &coordinator,
                    &request,
                    &ready,
                    "runtime-s1",
                    &evidence,
                    fence,
                    None,
                    None,
                    false,
                    "none",
                    #[cfg(all(windows, target_arch = "x86_64"))]
                    None,
                )?;
                assert!(closed.is_none(), "a kept (non-once) turn drains nothing");
                assert!(unsettled.is_none(), "{unsettled:?}");
                ticker.join().unwrap();
                let reached = crate::turn_dispatch::wait_for_emitted_heartbeats(
                    "a1",
                    K_TICKS_IN_LOCK,
                    Duration::from_secs(10),
                );
                assert!(
                    reached,
                    "expected {K_TICKS_IN_LOCK} turn.alive heartbeat lines while the locked body runs, got {}",
                    crate::turn_dispatch::emitted_heartbeats_for("a1").len()
                );
                let c1 = crate::turn_dispatch::emitted_heartbeats_for("a1").len();
                assert!(
                    c1 >= K_TICKS_IN_LOCK,
                    "expected at least {K_TICKS_IN_LOCK} turn.alive lines while the locked body runs, got {c1}"
                );
                for line in crate::turn_dispatch::emitted_heartbeats_for("a1") {
                    assert!(
                        crate::turn_progress::is_heartbeat_line(&line),
                        "emitted heartbeat must be a turn.alive line, got {line:?}"
                    );
                }
                // Dispatch waits for the real writer with its cleanup budget.
                // Only the observer can own the mailbox once both have exited.
                let mailbox = observed
                    .recv_timeout(Duration::from_secs(60))
                    .expect("dispatch stopped and waited for the heartbeat writer");
                let mailbox = Arc::try_unwrap(mailbox)
                    .unwrap_or_else(|_| panic!("heartbeat writer or sender survived dispatch"));
                assert!(
                    mailbox.stopped_and_empty(),
                    "pending or open heartbeat mailbox"
                );
                Ok((result, c1))
            })
        },
    );
    WAIT_PROBE.set(None);
    let (outcome, c1) = outcome.expect("the stubbed host turn completes");
    assert_eq!(
        outcome,
        wefton_feature_ports::sessions::SessionHostOutcome::default()
    );
    assert_eq!(
        released.load(Ordering::SeqCst),
        1,
        "the agent lock releases once"
    );
    assert!(
        c1 >= K_TICKS_IN_LOCK,
        "the locked body must have recorded at least {K_TICKS_IN_LOCK} heartbeat lines, got {c1}"
    );
    for _ in 0..M_TICKS_AFTER_RELEASE {
        fixture_clock.advance(TICK_MS);
    }
    let c2 = crate::turn_dispatch::emitted_heartbeats_for("a1").len();
    assert_eq!(
        c2, c1,
        "no turn.alive heartbeat may be emitted after the agent lock is released: c1={c1} c2={c2}"
    );
}

#[test]
fn retained_claim_fences_old_owner_and_only_takes_over_in_same_epoch() {
    use wefton_contracts::platform_tree_records::WorkIdentity;
    let mut graph = service_graph(1).unwrap();
    let fixture = admitted_host(&mut graph, "leader");
    let work = WorkIdentity {
        interface_revision: wefton_contracts::platform_records::interface_revision(),
        schema_version: 1,
        request_id: "req-1".into(),
        scope: PlatformScope {
            os: "linux".into(),
            user_identity: "fixture-user".into(),
            data_dir_identity: "fixture-data-dir".into(),
            project_id: Some("p1".into()),
        },
        reason_code: "recovery".into(),
        project_id: "p1".into(),
        agent_id: "a1".into(),
        run_id: "run-1".into(),
        session_id: "s1".into(),
        turn_id: Some("turn-1".into()),
        attempt_id: "attempt-1".into(),
        request_message_ids: vec!["msg-1".into()],
        task_ids: vec!["task-1".into()],
        runtime_id: "runtime.r".into(),
        mode: "agent".into(),
        context_identity_ref: "ctx-1".into(),
        owner_epoch: 2,
        checkpoint_ref: None,
        stop_intent_revision: 1,
        predecessor_attempt_id: None,
    };
    let _lock = fixture
        .coordinator
        ._store
        .store()
        .acquire_file_lock(
            Path::new("locks/project-p1.lock"),
            &wefton_state_ports::store::default_lock_options(),
        )
        .expect("project lock");
    let claim = |w: &WorkIdentity| super::host_retained::claim_work(&fixture.coordinator, w);
    claim(&work).expect("initial claim");
    let mut old = work.clone();
    old.owner_epoch = 1;
    old.attempt_id = "attempt-2".into();
    let error = claim(&old).expect_err("newer owner fences stale claimant");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("claim_lost".into()))
    );
    let mut other_epoch = old.clone();
    other_epoch.owner_epoch = 3;
    assert!(
        claim(&other_epoch).is_err(),
        "takeover across epochs is refused"
    );
    let mut next = work.clone();
    next.attempt_id = "attempt-2".into();
    claim(&next).expect("ended attempt transfers within its owner epoch");
}

#[test]
fn host_turn_run_reports_unsettled_when_verdict_record_fails() {
    // A reviewer turn whose verdict record fails with a machine error:
    // the turn completes without failing the host, and its intent stays
    // in `turn-intents` for the runner to retry instead of dropping it.
    let mut graph = service_graph(1).unwrap();
    let AdmittedHost {
        ready,
        mut coordinator,
        released,
        evidence,
        ..
    } = admitted_host(&mut graph, "reviewer");
    struct SleepClock;
    impl ClockPort for SleepClock {
        fn now(&self) -> SystemTime {
            SystemTime::UNIX_EPOCH
        }
        fn sleep(&self, _: u64) {}
        fn deadline_after(&self, remaining: Duration) -> Option<Instant> {
            deadline_support::deadline_after(remaining)
        }
        fn reconcile_clock(
            &self,
            operation: &OperationClock,
        ) -> Result<ClockReconcileResult, WeftonError> {
            FixtureClock {
                calls: AtomicU64::new(0),
                extra_ms: AtomicU64::new(0),
            }
            .reconcile_clock(operation)
        }
    }
    coordinator._clock = Arc::new(SleepClock);
    let store = coordinator._store.project_store("p1").unwrap();
    // The answered message is a review request bound to task t9.
    let m1 = store.get("messages", "m1").unwrap().unwrap();
    store
        .update("messages", "m1", Some(m1.version), &mut |row| {
            row.fields
                .insert("task_id".into(), JsonValue::String("t9".into()));
            row.fields
                .insert("type".into(), JsonValue::String("REVIEW_REQUEST".into()));
            row.fields.insert(
                "body".into(),
                JsonValue::Object(BTreeMap::from([
                    ("kind".into(), JsonValue::String("review_request".into())),
                    ("taskId".into(), JsonValue::String("t9".into())),
                    (
                        "reportRevision".into(),
                        JsonValue::Number(JsonNumber::Unsigned(1)),
                    ),
                    ("text".into(), JsonValue::String("fixture prompt".into())),
                ])),
            );
            Ok(None)
        })
        .unwrap();
    store
        .insert(
            "tasks",
            &InsertRecord {
                id: "t9".into(),
                fields: BTreeMap::from([
                    ("projectId".into(), JsonValue::String("p1".into())),
                    (
                        "reportRevision".into(),
                        JsonValue::Number(JsonNumber::Unsigned(1)),
                    ),
                    ("reviewerAgentId".into(), JsonValue::String("a1".into())),
                    (
                        "reviewRequestMessageId".into(),
                        JsonValue::String("m1".into()),
                    ),
                    (
                        "reviewCopy".into(),
                        JsonValue::Object(BTreeMap::from([
                            ("reviewerAgentId".into(), JsonValue::String("a1".into())),
                            (
                                "reportRevision".into(),
                                JsonValue::Number(JsonNumber::Unsigned(1)),
                            ),
                        ])),
                    ),
                ]),
            },
        )
        .unwrap();
    // An earlier attempt already carried the verdict line.
    store
        .insert(
            "verdict-attempts",
            &InsertRecord {
                id: "m1".into(),
                fields: BTreeMap::from([
                    (
                        "reply".into(),
                        JsonValue::String("VERDICT PASS: looks good".into()),
                    ),
                    ("early".into(), JsonValue::Bool(false)),
                ]),
            },
        )
        .unwrap();

    let mut request = host_input_tests::request();
    request.actor = Some("agent:a1".into());
    request.project = Some("p1".into());
    let (outcome, _closed, unsettled) = crate::session_command::host_agent_lock::with_agent_lock(
        &FixtureAgents {
            released,
            role: "reviewer",
            runtime: None,
        },
        "p1",
        "a1",
        424242,
        |fence| {
            super::host_turn::run(
                &coordinator,
                &request,
                &ready,
                "runtime-s1",
                &evidence,
                fence,
                None,
                None,
                false,
                "none",
                #[cfg(all(windows, target_arch = "x86_64"))]
                None,
            )
        },
    )
    .expect("the turn itself completes");
    assert_eq!(
        outcome,
        wefton_feature_ports::sessions::SessionHostOutcome::default()
    );
    assert!(
        unsettled.is_none(),
        "a machine error keeps the intent instead of settling: {unsettled:?}"
    );
    let intents = store.list("turn-intents", &|_| true).unwrap();
    assert_eq!(intents.len(), 1, "the intent stays for retry");
    assert_eq!(
        intents[0].fields.get("lastError"),
        Some(&JsonValue::String("test_owner_failure".into())),
        "{:?}",
        intents[0].fields
    );
}

#[test]
fn host_turn_run_discards_overflowed_muse_session_even_on_first_prompt() {
    let mut graph = service_graph(1).unwrap();
    let AdmittedHost {
        mut ready,
        mut coordinator,
        released,
        evidence,
        ..
    } = admitted_host_full(&mut graph, "leader", None, None, false, "meta.muse", None);
    ready.admitted.runtime_session_id = None;
    coordinator._transports = vec![Arc::new(FixtureTransport {
        runtime: Some("meta.muse"),
        overflow: true,
        #[cfg(unix)]
        refusal: None,
    })];
    let store = coordinator._store.project_store("p1").unwrap();
    assert!(crate::continuity::get(store, "a1").unwrap().is_some());
    let mut request = host_input_tests::request();
    request.actor = Some(evidence.principal.clone());
    request.project = Some("p1".into());
    let error = super::host_agent_lock::with_agent_lock(
        &FixtureAgents {
            released,
            role: "leader",
            runtime: Some("meta.muse"),
        },
        "p1",
        "a1",
        424242,
        |fence| {
            super::host_turn::run(
                &coordinator,
                &request,
                &ready,
                "runtime-s1",
                &evidence,
                fence,
                None,
                None,
                false,
                "none",
                #[cfg(all(windows, target_arch = "x86_64"))]
                None,
            )
        },
    )
    .unwrap_err();
    assert_eq!(
        error.details.get("turn_status"),
        Some(&JsonValue::String("failed".into())),
        "{error:?}"
    );
    assert!(crate::continuity::get(store, "a1").unwrap().is_none());
}

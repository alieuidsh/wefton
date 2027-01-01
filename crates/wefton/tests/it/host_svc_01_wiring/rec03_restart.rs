use super::*;
use wefton_foundation::core_error::JsonValue;
use wefton_sessions::sessions::recovery_provider::HOLDS;

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

#[test]
fn session_recovery_refusals_bilingual_release() {
    let h = harness::Prod::new();
    h.seed_project(PROJECT);
    let store = h.state_inputs().state.project_store(PROJECT).unwrap();
    for (actor, outcome, reason, token) in [
        ("agent:worker", "settled", "checked", "leader_required"),
        (ACTOR, "retry", "checked", "recovery_release_invalid"),
        (ACTOR, "settled", " ", "recovery_release_invalid"),
        (ACTOR, "abandoned", "checked", "recovery_release_not_held"),
        (
            "model:atlas",
            "abandoned",
            "checked",
            "recovery_release_actor_not_human",
        ),
    ] {
        let mut args = vec![
            "session",
            "release",
            "--project",
            PROJECT,
            "--actor",
            actor,
            "--work",
            "msg",
            "--outcome",
            outcome,
            "--reason",
            reason,
        ];
        let line = h.run_cli(&args);
        assert_eq!(
            line.status.code(),
            Some(6),
            "{:?} {:?}",
            line.stdout_str(),
            line.stderr_str()
        );
        assert!(
            line.stdout_str().contains(" / 已拒絕"),
            "{}",
            line.stdout_str()
        );
        args.push("--json");
        let json = h.run_cli(&args);
        assert_eq!(json.status.code(), Some(6));
        let v: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
        assert_eq!(v["reason"], token);
        assert_eq!(
            line.stdout_str().trim(),
            format!("{token} {}", v["message"].as_str().unwrap())
        );
        assert!(store.list(HOLDS, &|_| true).unwrap().is_empty());
    }
}

#[test]
fn release_is_terminal_and_audited() {
    for outcome in ["settled", "abandoned"] {
        let held = HeldTurn::held();
        assert_eq!(held.release(outcome)["reason"], "recovery_released");
        held.check_retired(outcome);
        held.refused("recovery_release_not_held");
        let audit =
            std::fs::read_to_string(held.h.data_dir().join(wefton_foundation::AUDIT_LOG_FILE))
                .unwrap();
        assert_eq!(
            audit
                .lines()
                .filter(|l| l.contains("recovery.release")
                    && l.contains(ACTOR)
                    && l.contains("checked"))
                .count(),
            1
        );
    }
}

fn with_server(h: &harness::Prod, check: impl FnOnce(serde_json::Value)) {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use wefton::app_entry::host_service_ipc::{ServeOptions, serve};
    let ready = h.data_dir().join("service.ready");
    let shutdown = Arc::new(AtomicBool::new(false));
    std::thread::scope(|scope| {
        let server = scope.spawn(|| {
            serve(
                h.state_inputs(),
                h.execution_inputs(),
                &h.handles(),
                ServeOptions {
                    project_id: PROJECT.into(),
                    idle_timeout: Some(Duration::from_secs(120)),
                    ready_file: Some(ready.clone()),
                    shutdown: shutdown.clone(),
                    parent_binding: None,
                    resume_stop_intent: false,
                },
            )
        });
        let start = std::time::Instant::now();
        while !ready.is_file() && !server.is_finished() && start.elapsed() < Duration::from_secs(60)
        {
            std::thread::sleep(Duration::from_millis(10));
        }
        if !ready.is_file() {
            shutdown.store(true, Ordering::SeqCst);
            let _ = server.join();
            panic!("host service did not become ready");
        }
        let status = h.run_cli(&["host-service", "status", "--project", PROJECT]);
        let holds = h.run_cli(&["session", "holds", "--project", PROJECT, "--json"]);
        shutdown.store(true, Ordering::SeqCst);
        server.join().unwrap().unwrap();
        assert!(status.status.success(), "{}", status.stderr_str());
        let value: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
        let listing: serde_json::Value = serde_json::from_slice(&holds.stdout).unwrap();
        let summary = &value["recovery"];
        assert_eq!(summary["holder"]["pid"], std::process::id());
        assert_eq!(listing["holder"], summary["holder"]);
        assert_eq!(
            summary["holder"]["startIdentity"],
            wefton_process::owner_process::start_identity(std::process::id()).unwrap()
        );
        assert_eq!(summary["holder"]["bootIdentity"], summary["boot_identity"]);
        assert_eq!(summary["holder"]["epoch"], summary["claim_epoch"]);
        assert_eq!(
            summary["supervisor_tree_id"],
            format!("host-service:{PROJECT}")
        );
        check(summary.clone());
    });
    std::fs::remove_file(ready).unwrap();
}

#[test]
fn rec03_restart_identity_holder() {
    let h = harness::Prod::new();
    seed_leader(&h);
    for epoch in 1..=2 {
        with_server(&h, |status| assert_eq!(status["claim_epoch"], epoch));
        // Reusing the PID alone, even on this boot, cannot identify a holder.
        let store = h.state_inputs().state.project_store(PROJECT).unwrap();
        let id = format!("epoch:host-service:{PROJECT}");
        let current = store.get("lifecycle-claims", &id).unwrap().unwrap();
        assert!(!current.fields.contains_key("pid"));
        store
            .update("lifecycle-claims", &id, Some(current.version), &mut |r| {
                r.fields.insert(
                    "pid".into(),
                    JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                        std::process::id().into(),
                    )),
                );
                let start =
                    wefton_process::owner_process::start_identity(std::process::id()).unwrap();
                let boot = h.execution_inputs().clock.boot_identity().unwrap();
                r.fields.insert(
                    "startIdentity".into(),
                    text(if epoch == 1 { "old-process" } else { &start }),
                );
                r.fields.insert(
                    "bootIdentity".into(),
                    text(if epoch == 2 { "old-boot" } else { &boot }),
                );
                Ok(None)
            })
            .unwrap();
        let listed = h.run_cli(&["session", "holds", "--project", PROJECT, "--json"]);
        assert!(
            serde_json::from_slice::<serde_json::Value>(&listed.stdout).unwrap()["holder"]
                .is_null()
        );
    }
}

fn queue(h: &harness::Prod) -> String {
    seed_leader(h);
    queue_message(h, "report")
}

fn queue_message(h: &harness::Prod, key: &str) -> String {
    h.send(&wefton_contracts::proto_envelope::EnvelopeInput {
        project_id: PROJECT.into(),
        from: LEADER.into(),
        to: WORKER.into(),
        message_type: wefton_contracts::proto_vocab::MessageType::Info,
        body: [("text".into(), text("check the report"))].into(),
        idempotency_key: key.into(),
        task_id: None,
        thread_id: None,
        correlation_id: None,
        priority: None,
        response_required: None,
        message_id: None,
        context_policy: None,
    })
    .unwrap()
    .message_id
}

fn run(h: &harness::Prod) {
    let mut request = harness::sessions::host_request(WORKER, PROJECT, "human:operator");
    request.model = Some("gpt-5.6-terra".into());
    request.effort = Some("low".into());
    h.run_host(&request).unwrap();
}

#[test]
fn rec03_restart_accepted() {
    let h = harness::Prod::new_with_scripted_runtime();
    let message = queue(&h);
    run(&h);
    let store = h.state_inputs().state.project_store(PROJECT).unwrap();
    let rows = store
        .list("tasks_messages_recovery", &|r| {
            r.fields.get("message_id") == Some(&text(&message))
        })
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].fields["send_state"], text("accepted"));
    assert_eq!(rows[0].fields["effect"], text("accepted"));
    assert_eq!(rows[0].fields["evidence"], text("abc123"));
}

use std::{
    io::{BufRead, Write},
    os::unix::process::CommandExt,
    path::PathBuf,
    process::{Command, Stdio},
    sync::Arc,
};
use wefton_contracts::{
    platform_tree_records::{AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism},
    steer::{SteerOutcome, SteerRequest},
    turn_contract::*,
};
use wefton_execution_ports::transport::{RuntimeOpenRequest, TransportPort};
use wefton_feature_ports::{commands::GlobalContext, sessions::SessionService};
use wefton_foundation::core_error::WeftonError;

struct CountingRuntime {
    path: PathBuf,
    inner: harness::ext::ScriptedRouter,
}

fn transports(ctx: &GlobalContext) -> Vec<Arc<dyn TransportPort>> {
    vec![Arc::new(CountingRuntime {
        path: ctx.data_dir.join("effects"),
        inner: harness::ext::ScriptedRouter::observe_launches(
            wefton_transports::session_rpc::reviewed_codex_identity().runtime_id,
            || {},
        ),
    })]
}
impl TransportPort for CountingRuntime {
    fn runtime_id(&self) -> Option<&str> {
        self.inner.runtime_id()
    }
    fn open_runtime(&self, r: &RuntimeOpenRequest) -> Result<String, WeftonError> {
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(self.path.with_file_name("opens"))
            .unwrap();
        writeln!(
            file,
            "{}:{}",
            r.model.as_deref().unwrap_or("-"),
            r.effort.as_deref().unwrap_or("-"),
        )
        .unwrap();
        self.inner.open_runtime(r)
    }
    fn resume_runtime(&self, id: &str, r: &RuntimeOpenRequest) -> Result<String, WeftonError> {
        self.inner.resume_runtime(id, r)
    }
    fn interrupt(&self, r: &CancellationRequest) -> Result<TurnResult, WeftonError> {
        self.inner.interrupt(r)
    }
    fn steer(&self, r: &SteerRequest) -> Result<SteerOutcome, WeftonError> {
        self.inner.steer(r)
    }
    fn drain(&self, r: &CloseRequest) -> CloseResult {
        self.inner.drain(r)
    }
    fn send_turn(
        &self,
        _: &TurnRequest,
        _: &mut dyn FnMut(TurnEvent),
    ) -> Result<TurnResult, WeftonError> {
        panic!("missing provider acknowledgement")
    }
    fn send_turn_with_acceptance(
        &self,
        r: &TurnRequest,
        ack: &mut dyn FnMut(&str) -> Result<(), WeftonError>,
        event: &mut dyn FnMut(TurnEvent),
    ) -> Result<TurnResult, WeftonError> {
        self.inner.send_turn_with_acceptance(
            r,
            &mut |id| {
                let mut file = std::fs::OpenOptions::new()
                    .append(true)
                    .create(true)
                    .open(&self.path)
                    .unwrap();
                writeln!(file, "{}", r.message_id).unwrap();
                file.sync_all().unwrap();
                if std::env::var_os(CHILD_ROOT).is_some() {
                    std::thread::sleep(Duration::from_secs(20));
                }
                ack(id)
            },
            event,
        )
    }
}

const CHILD_ROOT: &str = "WEFTON_TEST_INTERRUPTED_TURN";
const CHILD_MODEL: &str = "WEFTON_TEST_INTERRUPTED_MODEL";
const CHILD_EFFORT: &str = "WEFTON_TEST_INTERRUPTED_EFFORT";
const TERRA: &str = "gpt-5.6-terra";
const SOL: &str = "gpt-5.6-sol";

fn send_child(root: PathBuf) {
    let context = GlobalContext {
        data_dir: root,
        data_source: "flag".into(),
        actor: None,
        project: Some(PROJECT.into()),
        json_output: true,
        platform: "linux".into(),
    };
    let factories = wefton::n01_service_factories_with_harness_transports(transports);
    let set = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|e| panic!("{}", e.cause.message));
    let mut request = harness::sessions::host_request(WORKER, PROJECT, "human:operator");
    request.model = std::env::var(CHILD_MODEL).ok().filter(|s| !s.is_empty());
    request.effort = std::env::var(CHILD_EFFORT).ok().filter(|s| !s.is_empty());
    set.handles().run_host(&request).unwrap();
    panic!("missed send barrier");
}

fn kill_at_send(h: &harness::Prod, after_effect: bool) {
    kill_at_send_with_flags(h, after_effect, Some(TERRA), Some("low"));
}

fn kill_at_send_with_flags(
    h: &harness::Prod,
    after_effect: bool,
    model: Option<&str>,
    effort: Option<&str>,
) {
    use wefton_service::orch_service::*;
    let state = h.state_inputs();
    let exec = h.execution_inputs();
    let service = new_service(
        state.state.clone(),
        state.folder_guard.clone(),
        ServiceOptions {
            data_dir: h.data_dir().into(),
            verify_root: None,
            verify_sandbox: None,
            lock_stale_ms: default_lock_stale_ms(),
            lock_timeout_ms: default_lock_timeout_ms(),
            lock_heartbeat_ms: default_lock_heartbeat_ms(),
        },
        exec.process.clone(),
        exec.clock.clone(),
    )
    .unwrap();
    activate_effect_authorization(&service, "human:operator", None).unwrap();
    let dir = h.data_dir().join("projects").join(PROJECT);
    let db = rusqlite::Connection::open(dir.join("wefton.db")).unwrap();
    let version = if after_effect { 4 } else { 3 };
    db.execute_batch(&format!("CREATE TABLE spill(body BLOB);
        CREATE TRIGGER pause_send BEFORE UPDATE ON records WHEN NEW.collection='tasks-messages-recovery' AND NEW.version={version}
        BEGIN
            INSERT INTO spill VALUES(zeroblob(8388608));
            SELECT max(n) FROM (WITH RECURSIVE wait(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM wait WHERE n<100000000) SELECT n FROM wait);
        END;
        PRAGMA wal_checkpoint(TRUNCATE);")).unwrap();
    let mut child = wefton_testkit::command_from(std::env::current_exe().unwrap())
        .arg("host_svc_01_wiring::rec03_restart::rec03_restart_barriers")
        .arg("--exact")
        .env(CHILD_ROOT, h.data_dir())
        .env(CHILD_MODEL, model.unwrap_or_default())
        .env(CHILD_EFFORT, effort.unwrap_or_default())
        .spawn()
        .unwrap();
    let start = std::time::Instant::now();
    let wal = dir.join("wefton.db-wal");
    let reached = loop {
        if (after_effect
            && std::fs::metadata(h.data_dir().join("effects")).is_ok_and(|m| m.len() > 0))
            || (!after_effect && std::fs::metadata(&wal).is_ok_and(|m| m.len() > 3 * 1024 * 1024))
        {
            break true;
        }
        if child.try_wait().unwrap().is_some() || start.elapsed() > Duration::from_secs(60) {
            break false;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    assert!(child.id() > 1);
    let _ = child.kill();
    child.wait().unwrap();
    assert!(reached, "send barrier {version}");
    db.execute_batch("DROP TRIGGER pause_send; DROP TABLE spill;")
        .unwrap();
}

fn orphan(h: &harness::Prod, work_ref: String, epoch: u64) -> (RuntimeGroup, u32, String) {
    let mut cmd = Command::new("/bin/sh");
    cmd.args(["-c", "sleep 300 & echo $!; wait"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0);
    let mut group = RuntimeGroup::new(cmd.spawn().unwrap());
    let pid = group.child.id();
    let descendant = std::io::BufReader::new(group.child.stdout.take().unwrap())
        .lines()
        .next()
        .unwrap()
        .unwrap()
        .parse()
        .unwrap();
    let ticks = wefton_process::owner_process::start_identity(pid)
        .unwrap()
        .rsplit(':')
        .next()
        .unwrap()
        .to_owned();
    let exec = h.execution_inputs();
    let boot = exec.clock.boot_identity().unwrap();
    let mut scope = exec.platform_scope.clone();
    scope.project_id = Some(PROJECT.into());
    let (sup, _) =
        wefton::app_entry::host_service_ipc::build_supervisor(h.state_inputs(), exec, &h.handles());
    let resource = format!("session:{PROJECT}:{WORKER}");
    let claim = sup
        .acquire_claim(&LifecycleClaimAcquireRequest {
            interface_revision: interface_revision(),
            schema_version: schema_version(),
            request_id: "session".into(),
            scope: scope.clone(),
            reason_code: "session_run".into(),
            operation_id: "acquire".into(),
            requester_identity: WORKER.into(),
            deadline: PlatformDeadline {
                operation_id: "acquire".into(),
                phase: "acquire".into(),
                remaining_ms: 5000,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Verified,
            },
            data_dir_identity: scope.data_dir_identity.clone(),
            owner_identity: WORKER.into(),
            owner_epoch: epoch,
            expected_fencing_revision: 0,
            resource_identity: resource,
        })
        .unwrap()
        .claim
        .unwrap();
    let id = format!("process-group:{boot}:{pid}:{ticks}");
    sup.register_tree(&ProcessTreeIdentity {
        interface_revision: interface_revision(),
        schema_version: schema_version(),
        request_id: "register".into(),
        scope,
        reason_code: "spawn".into(),
        tree_id: id.clone(),
        work_identity_ref: work_ref,
        owner_epoch: epoch,
        boot_identity: boot,
        root_pid: pid,
        root_start_identity: ticks,
        supervision_ref: id.clone(),
        supervision_mechanism: SupervisionMechanism::ProcessGroup,
        assignment_status: AssignmentStatus::NotApplicable,
        mechanism_evidence_ref: id.clone(),
        lifecycle_claim_ref: claim.claim_ref,
        backend_invocation_id: "launch".into(),
        launch_version_ref: "version".into(),
        created_at: SystemTime::now(),
        last_verified_at: SystemTime::now(),
    })
    .unwrap();
    (group, descendant, id)
}

#[test]
fn rec03_restart_barriers() {
    if let Some(root) = std::env::var_os(CHILD_ROOT) {
        return send_child(root.into());
    }
    for (after_effect, pinned) in [(true, false), (false, false), (false, true)] {
        let h = harness::Prod::build(Some(transports));
        let message = queue(&h);
        if pinned {
            set_pin(&h, SOL, "high", None);
        }
        kill_at_send(&h, after_effect);
        let store = h.state_inputs().state.project_store(PROJECT).unwrap();
        let intents = store.list("tasks_messages_recovery", &|_| true).unwrap();
        let row = &intents[0];
        let value = |name: &str| match &row.fields[name] {
            JsonValue::String(s) => s.as_str(),
            _ => panic!("missing {name}"),
        };
        assert_eq!(
            value("send_state"),
            if after_effect { "sending" } else { "intent" }
        );
        let (mut group, descendant, id) = orphan(
            &h,
            format!("work:{}/{}", value("run_id"), value("attempt_id")),
            1,
        );
        for _ in 0..2 {
            with_server(&h, |status| {
                assert_eq!(status["tree_id"], id, "{status}");
                assert!(status["last_recovery_id"].is_string());
                assert_eq!(
                    status["decision_counts"]["restart"],
                    usize::from(!after_effect)
                );
                assert_eq!(status["session_id"], value("session_id"));
                assert_eq!(status["hold_count"], usize::from(after_effect), "{status}");
                assert_eq!(status["counts"]["replays"], usize::from(!after_effect));
            });
            assert!(group.observed_exit(descendant, Duration::from_secs(2)));
            let opens = std::fs::read_to_string(h.data_dir().join("opens")).unwrap();
            let expected = if after_effect {
                "gpt-5.6-terra:low\n"
            } else {
                "gpt-5.6-terra:low\ngpt-5.6-terra:low\n"
            };
            assert_eq!(opens, expected);
            assert_eq!(
                std::fs::read_to_string(h.data_dir().join("effects"))
                    .unwrap()
                    .trim(),
                message
            );
            if after_effect {
                let holds = store.list(HOLDS, &|_| true).unwrap();
                assert_eq!(holds.len(), 1);
                assert_eq!(holds[0].fields["reason"], text("recovery_effect_uncertain"));
                let inbox: serde_json::Value = wefton_state_ports::stall_zero::decode(
                    &store.list("leader-inbox", &|_| true).unwrap()[0],
                )
                .unwrap();
                assert_eq!(
                    inbox["pending"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter(|n| n["kind"] == "recovery.hold")
                        .count(),
                    1
                );
            } else {
                #[cfg(feature = "stall-zero-a")]
                {
                    use wefton_state_ports::stall_zero::{DISPATCHES, decode};
                    let dispatch: wefton_contracts::stall_zero::LivenessSnapshotV1 = decode(
                        &store
                            .get(DISPATCHES, value("dispatch_id"))
                            .unwrap()
                            .unwrap(),
                    )
                    .unwrap();
                    assert_eq!(
                        dispatch.dispatch.phase,
                        wefton_contracts::stall_zero::DispatchPhase::Ended
                    );
                    assert_eq!(dispatch.dispatch.message_id.as_ref(), Some(&message));
                }
                assert_eq!(store.list("settled-replies", &|_| true).unwrap().len(), 1);
                let decisions = store
                    .list("recovery-decisions", &|r| {
                        r.fields.get("action") == Some(&text("restart"))
                    })
                    .unwrap();
                assert_eq!(decisions.len(), 1);
                let decision = &decisions[0];
                assert_eq!(decision.fields["oldAttempt"], row.fields["attempt_id"]);
                assert_eq!(decision.fields["oldEpoch"], row.fields["owner_epoch"]);
                assert_eq!(
                    decision.fields["epoch"],
                    JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(2))
                );
                assert_ne!(decision.fields["newAttempt"], decision.fields["oldAttempt"]);
            }
        }
        if after_effect {
            let release = h.run_cli(&[
                "session",
                "release",
                "--project",
                PROJECT,
                "--work",
                &message,
                "--actor",
                ACTOR,
                "--outcome",
                "settled",
                "--reason",
                "confirmed by operator",
                "--json",
            ]);
            assert!(release.status.success(), "{}", release.stdout_str());
            let recovered = h.run_cli(&["session", "recover", "--project", PROJECT, "--json"]);
            assert!(recovered.status.success(), "{}", recovered.stdout_str());
            with_server(&h, |status| {
                assert_eq!(status["hold_count"], 0);
                assert_eq!(status["counts"]["settlements"], 1);
                assert_eq!(status["decision_counts"]["release"], 1);
                assert_eq!(status["counts"]["replays"], 0);
            });
            assert_eq!(
                std::fs::read_to_string(h.data_dir().join("effects"))
                    .unwrap()
                    .trim(),
                message
            );
        }
    }
}

fn set_pin(h: &harness::Prod, model: &str, effort: &str, retired: Option<&str>) {
    h.state_inputs()
        .state
        .project_store(PROJECT)
        .unwrap()
        .update("agents", WORKER, None, &mut |row| {
            row.fields.insert("modelId".into(), text(model));
            row.fields.insert("effort".into(), text(effort));
            if let Some(retired) = retired {
                row.fields.insert("retiredModelId".into(), text(retired));
            }
            Ok(None)
        })
        .unwrap();
}

#[test]
fn unknown_seat_model_is_not_called_retired() {
    let h = harness::Prod::new_with_scripted_runtime();
    queue(&h);
    set_pin(&h, "never-offered-model", "high", None);
    let request = harness::sessions::host_request(WORKER, PROJECT, "human:operator");
    let error = h.run_host(&request).expect_err("unknown pin must be held");
    assert!(
        error.message.contains("not in the current list"),
        "{}",
        error.message
    );
    assert!(
        error.message.contains("目前清單中沒有"),
        "{}",
        error.message
    );
    assert!(!error.message.contains("is gone from"), "{}", error.message);
}

fn register_interrupted_tree(h: &harness::Prod) -> (RuntimeGroup, u32) {
    let store = h.state_inputs().state.project_store(PROJECT).unwrap();
    let intents = store.list("tasks_messages_recovery", &|_| true).unwrap();
    let [intent] = intents.as_slice() else {
        panic!("expected one interrupted turn");
    };
    let field = |name| match &intent.fields[name] {
        JsonValue::String(value) => value.as_str(),
        _ => panic!("missing {name}"),
    };
    let (group, descendant, _) = orphan(
        h,
        format!("work:{}/{}", field("run_id"), field("attempt_id")),
        1,
    );
    (group, descendant)
}

#[test]
fn stopsafe_stop_at_bound_closes_the_tree_and_startup_recovers_once() {
    use std::io::Read;
    use std::sync::atomic::AtomicBool;
    use std::time::Instant;
    use wefton::app_entry::host_service_ipc::{
        HostServiceClient, ServeOptions, WireResponse, serve,
    };
    use wefton_state_ports::host_work::WorkKind;

    let h = harness::Prod::build(Some(transports));
    let message = queue(&h);
    let state = h.state_inputs();
    let store = state.state.project_store(PROJECT).unwrap();
    let client = HostServiceClient::new(h.data_dir());
    // Virtual waits: the stop drain polls its whole 30 s budget
    // back-to-back instead of waiting it out (see NoSleepClock).
    let waits = std::sync::Arc::new(harness::ext::NoSleepClock::new(
        h.execution_inputs().clock.clone(),
    ));
    let mut execution = h.execution_inputs().clone();
    execution.clock = waits.clone();
    let at_start = |round: u8, check: &mut dyn FnMut()| {
        let ready = h.data_dir().join(format!("stopsafe-ready-{round}"));
        std::thread::scope(|threads| {
            let server = threads.spawn(|| {
                serve(
                    state,
                    &execution,
                    &h.handles(),
                    ServeOptions {
                        project_id: PROJECT.into(),
                        idle_timeout: Some(Duration::from_secs(15)),
                        ready_file: Some(ready.clone()),
                        shutdown: Arc::new(AtomicBool::new(false)),
                        parent_binding: None,
                        resume_stop_intent: round > 1,
                    },
                )
            });
            let deadline = Instant::now() + Duration::from_secs(10);
            while !ready.is_file() {
                assert!(Instant::now() < deadline && !server.is_finished());
                std::thread::sleep(Duration::from_millis(10));
            }
            check();
            server.join().unwrap().unwrap();
        });
    };
    let stop_with_work = |id| {
        let turn = store.begin_host_work(WorkKind::Turn, id).unwrap().unwrap();
        waits.reset_slept_ms();
        let started = Instant::now();
        let reply = client.stop(PROJECT).unwrap();
        let WireResponse::Error {
            reason, message, ..
        } = reply
        else {
            panic!("expected pending work at stop, got {reply:?}");
        };
        assert_eq!(reason, "lifecycle_open_work_pending");
        assert!(message.contains(&format!("turn {id}")), "{message}");
        let slept = waits.slept_ms();
        assert!(
            (29_000..36_000).contains(&slept),
            "stop must poll about the full 30 s drain budget, slept {slept} ms virtually"
        );
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "virtual waits answer fast, took {:?}",
            started.elapsed()
        );
        drop(turn);
    };
    let recovered = || store.get("recovery-passes", "last").unwrap();
    at_start(1, &mut || {
        kill_at_send(&h, true);
        let (mut group, descendant) = register_interrupted_tree(&h);
        stop_with_work("interrupted-turn");
        assert!(group.observed_exit(descendant, Duration::from_secs(2)));
        assert!(recovered().is_none());
    });
    let mut first_recovery = None;
    at_start(2, &mut || {
        first_recovery = recovered();
        assert!(first_recovery.is_some());
        assert_eq!(store.list_page(HOLDS, "", 2).unwrap().len(), 1);
        stop_with_work("another-turn");
    });
    at_start(3, &mut || {
        assert_eq!(recovered(), first_recovery);
        assert_eq!(store.list_page(HOLDS, "", 2).unwrap().len(), 1);
        let effects = std::fs::File::open(h.data_dir().join("effects")).unwrap();
        let mut sent = String::new();
        effects.take(1024).read_to_string(&mut sent).unwrap();
        assert_eq!(sent.trim(), message);
        assert!(matches!(
            client.stop(PROJECT).unwrap(),
            WireResponse::Stopped { .. }
        ));
    });
}

#[test]
fn rec03_restart_partial_or_unnamed_flags_fill_from_the_current_seat() {
    for (model, effort, pin, retired, first, second) in [
        (
            Some(TERRA),
            None,
            SOL,
            None,
            (TERRA, "high"),
            (TERRA, "low"),
        ),
        (None, Some("low"), TERRA, None, (SOL, "low"), (TERRA, "low")),
        (None, None, TERRA, Some(SOL), (SOL, "high"), (TERRA, "low")),
    ] {
        let h = harness::Prod::build(Some(transports));
        let message = queue(&h);
        set_pin(&h, SOL, "high", None);
        kill_at_send_with_flags(&h, false, model, effort);
        let (mut group, descendant) = register_interrupted_tree(&h);
        // The seat may have changed its pin or adopted its follower while
        // the old process was down. Only omitted flags take its current settings.
        set_pin(&h, pin, "low", retired);
        with_server(&h, |status| {
            assert_eq!(status["counts"]["replays"], 1, "{status}")
        });
        assert!(group.observed_exit(descendant, Duration::from_secs(2)));
        let opens = std::fs::read_to_string(h.data_dir().join("opens")).unwrap();
        assert_eq!(
            opens,
            format!("{}:{}\n{}:{}\n", first.0, first.1, second.0, second.1)
        );
        assert_eq!(
            std::fs::read_to_string(h.data_dir().join("effects"))
                .unwrap()
                .trim(),
            message
        );
    }
}

#[test]
fn rec03_restart_refuses_a_withdrawn_named_pair_once() {
    let h = harness::Prod::build(Some(transports));
    let message = queue(&h);
    kill_at_send(&h, false);
    let (mut group, descendant) = register_interrupted_tree(&h);
    let state = &h.state_inputs().state;
    state
        .store()
        .update("model-policy", "policy", None, &mut |row| {
            let JsonValue::Array(catalogue) = row.fields.get_mut("catalog").unwrap() else {
                panic!("missing catalogue");
            };
            catalogue.retain(|entry| {
                matches!(entry, JsonValue::Object(fields)
            if fields.get("model") != Some(&text(TERRA)))
            });
            Ok(None)
        })
        .unwrap();
    let store = state.project_store(PROJECT).unwrap();
    for _ in 0..2 {
        with_server(&h, |status| {
            assert_eq!(status["decision_counts"]["restart"], 1, "{status}");
            assert_eq!(status["hold_count"], 0, "{status}");
        });
        assert!(group.observed_exit(descendant, Duration::from_secs(2)));
        let row = store.get("messages", &message).unwrap().unwrap();
        assert_eq!(row.fields["delivery_state"], text("FAILED"));
        assert_eq!(row.fields["outcome"], text("model_not_found"));
        let notices = store
            .list("messages", &|row| {
                matches!(row.fields.get("body"), Some(JsonValue::Object(body))
                if body.get("kind") == Some(&text("model_refusal")))
            })
            .unwrap();
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].fields["to"], text(LEADER));
        let JsonValue::Object(body) = &notices[0].fields["body"] else {
            panic!("missing refusal");
        };
        assert_eq!(body["inReplyTo"], text(&message));
        let JsonValue::String(detail) = &body["text"] else {
            panic!("missing refusal text");
        };
        for words in [
            "--model gpt-5.6-terra --effort low",
            "is gone",
            "wefton agent set-model",
        ] {
            assert!(detail.contains(words), "{detail}");
        }
        assert_eq!(
            std::fs::read_to_string(h.data_dir().join("opens")).unwrap(),
            "gpt-5.6-terra:low\n"
        );
        assert!(!h.data_dir().join("effects").exists());
    }
}

#[test]
fn rec03_random_sequence() {
    use wefton_contracts::platform_tree_records::{
        TreeCloseStatus as Closed, TreeLivenessStatus as Live,
    };
    use wefton_sessions::session_command::restart::RecoveryPass;
    let mut seed = 0xe182_09abu32;
    eprintln!("seed={seed}");
    let h = harness::Prod::build(Some(transports));
    let message = queue(&h);
    kill_at_send(&h, true);
    let state = h.state_inputs().state.clone();
    let store = state.project_store(PROJECT).unwrap();
    let mut scope = h.execution_inputs().platform_scope.clone();
    scope.project_id = Some(PROJECT.into());
    let services = h.handles();
    let pass = RecoveryPass {
        state: state.clone(),
        clock: h.execution_inputs().clock.clone(),
        services: &services,
        scope,
        root: h.data_dir(),
    };
    let turn = pass.interrupted(None).unwrap().pop().unwrap();
    // Keep the connection, never a snapshot. Every step must see writes
    // made by the preceding recovery decision or server restart.
    let reads = store.hold_read_connection();
    for step in 0..200 {
        assert_eq!(
            store.list("tasks_messages_recovery", &|_| true).unwrap()[0].fields["send_state"],
            text("sending"),
            "step {step}"
        );
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        let dry = seed.is_multiple_of(2);
        let before = store.list(HOLDS, &|_| true).unwrap();
        match seed % 32 {
            0 | 1 => with_server(&h, |v| assert_eq!(v["hold_count"], 1)),
            _ => {
                let (live, closed) = match (seed >> 8) % 4 {
                    0 => (Live::IdentityMismatch, Closed::Refused),
                    1 => (Live::Dead, Closed::CleanupUnconfirmed),
                    2 => (Live::AliveMatch, Closed::CleanupUnconfirmed),
                    _ => (Live::Dead, Closed::VerifiedDead),
                };
                let result = pass.decide(&turn, live, closed, dry).unwrap();
                assert_eq!(
                    result.status,
                    wefton_contracts::platform_recovery_records::RecoveryReconcileStatus::Blocked,
                    "step {step}"
                );
                if dry {
                    assert_eq!(store.list(HOLDS, &|_| true).unwrap(), before);
                }
            }
        }
        assert!(
            store.list(HOLDS, &|_| true).unwrap().len() <= 1,
            "step {step}"
        );
        assert!(
            store
                .list("recovery-decisions", &|_| true)
                .unwrap()
                .is_empty(),
            "step {step}"
        );
        assert!(
            store.list("settled-replies", &|_| true).unwrap().is_empty(),
            "step {step}"
        );
        assert_eq!(
            std::fs::read_to_string(h.data_dir().join("effects"))
                .unwrap()
                .trim(),
            message,
            "step {step}"
        );
    }
    drop(reads);
    // The loop's server rounds hold the send, so the route road leaves
    // the message to the hold's road: recover stays blocked and the
    // message stays routed.
    let output = h.run_cli(&["session", "recover", "--project", PROJECT, "--json"]);
    assert_eq!(output.status.code(), Some(6), "{}", output.stdout_str());
    let row = store.get("messages", &message).unwrap().unwrap();
    assert_eq!(row.fields["delivery_state"], text("ROUTED"));
    assert!(
        output.stdout_str().contains(r#""status":"Blocked""#),
        "{}",
        output.stdout_str()
    );
    // Release ends the hold (covered by the rec03_release_* tests and
    // the barriers case below). The same kill without a hold runs anew
    // by itself (the nopin_takeover_* tests) and ends uncertain only
    // after its third take (the nopin_take_limit_* test).
}

#[test]
fn rec03_restart_reservation_is_atomic_and_one_shot() {
    use wefton_contracts::platform_tree_records::{
        TreeCloseStatus as Closed, TreeLivenessStatus as Live,
    };
    use wefton_sessions::{
        session_command::restart::RecoveryPass, sessions::recovery_identity::verify_claimed_work,
    };
    let h = harness::Prod::build(Some(transports));
    let message = queue(&h);
    kill_at_send(&h, false);
    let state = h.state_inputs().state.clone();
    let store = state.project_store(PROJECT).unwrap();
    let mut scope = h.execution_inputs().platform_scope.clone();
    scope.project_id = Some(PROJECT.into());
    let services = h.handles();
    let pass = RecoveryPass {
        state: state.clone(),
        clock: h.execution_inputs().clock.clone(),
        services: &services,
        scope,
        root: h.data_dir(),
    };
    let turn = pass.interrupted(None).unwrap().pop().unwrap();
    let binding = store
        .list("runtime-session-bindings", &|_| true)
        .unwrap()
        .pop()
        .unwrap();
    let changed = store
        .update(
            "runtime-session-bindings",
            &binding.id,
            Some(binding.version),
            &mut |r| {
                r.fields
                    .insert("runtime_session_id".into(), text("different-session"));
                Ok(None)
            },
        )
        .unwrap()
        .value;
    let preview = || {
        pass.decide(&turn, Live::Dead, Closed::VerifiedDead, true)
            .unwrap()
    };
    assert_eq!(preview().items[0].reason_code, "recovery_compat_changed");
    store
        .update(
            "runtime-session-bindings",
            &binding.id,
            Some(changed.version),
            &mut |r| {
                r.fields = binding.fields.clone();
                Ok(None)
            },
        )
        .unwrap();
    use wefton_state_ports::stall_zero::{DISPATCHES, decode, replace};
    #[cfg(feature = "stall-zero-a")]
    let intent = store
        .list("tasks_messages_recovery", &|_| true)
        .unwrap()
        .pop()
        .unwrap();
    #[cfg(feature = "stall-zero-a")]
    let JsonValue::String(dispatch_id) = &intent.fields["dispatch_id"] else {
        panic!("missing dispatch")
    };
    #[cfg(feature = "stall-zero-a")]
    let initial = store.get(DISPATCHES, dispatch_id).unwrap().unwrap();
    if let Some(row) = store.list(DISPATCHES, &|_| true).unwrap().pop() {
        let original: wefton_contracts::stall_zero::LivenessSnapshotV1 = decode(&row).unwrap();
        let mut expired = original.clone();
        expired.dispatch.admit_by = 0;
        store
            .commit_batch(&[replace(DISPATCHES, &row, &expired).unwrap()])
            .unwrap();
        assert_eq!(
            preview().status,
            wefton_contracts::platform_recovery_records::RecoveryReconcileStatus::Blocked
        );
        let changed = store.get(DISPATCHES, &row.id).unwrap().unwrap();
        store
            .commit_batch(&[replace(DISPATCHES, &changed, &original).unwrap()])
            .unwrap();
    }
    assert_eq!(preview().items[0].reason_code, "recovery_restart_pending");
    let decide = || pass.decide(&turn, Live::Dead, Closed::VerifiedDead, false);
    let db = rusqlite::Connection::open(
        h.data_dir()
            .join("projects")
            .join(PROJECT)
            .join("wefton.db"),
    )
    .unwrap();
    let before = store.get("messages", &message).unwrap();
    db.execute_batch("CREATE TRIGGER fail_decision BEFORE INSERT ON records WHEN NEW.collection='recovery-decisions' BEGIN SELECT RAISE(ABORT,'decision unavailable'); END;").unwrap();
    assert!(decide().is_err());
    assert!(verify_claimed_work(&turn.work, store).unwrap());
    assert_eq!(store.get("messages", &message).unwrap(), before);
    assert_eq!(
        store
            .list("tasks_messages_recovery", &|_| true)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        store
            .list("recovery_dispatch_claims", &|_| true)
            .unwrap()
            .len(),
        1
    );
    db.execute_batch("DROP TRIGGER fail_decision;").unwrap();
    let result = decide().unwrap();
    assert_eq!(result.items[0].reason_code, "recovery_restart_pending");
    assert!(!verify_claimed_work(&turn.work, store).unwrap());
    #[cfg(feature = "stall-zero-a")]
    {
        let reserved: wefton_contracts::stall_zero::LivenessSnapshotV1 =
            decode(&store.get(DISPATCHES, dispatch_id).unwrap().unwrap()).unwrap();
        assert_eq!(
            reserved.dispatch.phase,
            wefton_contracts::stall_zero::DispatchPhase::Claimed
        );
        assert_eq!(
            reserved.dispatch.generation,
            decode::<wefton_contracts::stall_zero::LivenessSnapshotV1>(&initial)
                .unwrap()
                .dispatch
                .generation
                + 1
        );
    }
    assert_eq!(
        store
            .list("recovery_dispatch_claims", &|_| true)
            .unwrap()
            .len(),
        2
    );
    // A second interruption between the committed successor and launch
    // cannot authorize another successor or a blind send.
    for _ in 0..2 {
        with_server(&h, |s| {
            assert_eq!(s["hold_count"], 1);
            assert_eq!(s["counts"]["replays"], 1);
        });
        assert!(!h.data_dir().join("effects").exists());
        assert_eq!(
            store.list(HOLDS, &|_| true).unwrap()[0].fields["reason"],
            text("recovery_evidence_missing")
        );
    }
}

#[test]
fn rec03_restart_status_survives_unreadable_summary() {
    let h = harness::Prod::new();
    seed_leader(&h);
    let db = rusqlite::Connection::open(
        h.data_dir()
            .join("projects")
            .join(PROJECT)
            .join("wefton.db"),
    )
    .unwrap();
    db.execute(
        "INSERT INTO records(collection,id,version,body) VALUES('recovery-passes','last',1,'[]')",
        [],
    )
    .unwrap();
    with_server(&h, |status| {
        assert_eq!(status["reason"], "recovery_status_unavailable");
        assert!(status["message"].as_str().unwrap().contains(" / "));
        assert!(status["counts"].is_null());
    });
}

#[test]
fn rec03_restart_preview_probes_without_closing_or_writing() {
    let h = harness::Prod::build(Some(transports));
    queue(&h);
    kill_at_send(&h, false);
    let store = h.state_inputs().state.project_store(PROJECT).unwrap();
    let snapshot = || {
        [
            "tasks_messages_recovery",
            "messages",
            "recovery_work_scope",
            "recovery_dispatch_claims",
            "recovery-decisions",
            HOLDS,
            "recovery-passes",
            "audit-obligations",
        ]
        .map(|name| store.list(name, &|_| true).unwrap())
    };
    let rows = store.list("tasks_messages_recovery", &|_| true).unwrap();
    let field = |key: &str| match &rows[0].fields[key] {
        JsonValue::String(s) => s.as_str(),
        _ => panic!("missing {key}"),
    };
    let (mut group, _, _) = orphan(
        &h,
        format!("work:{}/{}", field("run_id"), field("attempt_id")),
        1,
    );
    let preview = || {
        let before = snapshot();
        let result = h.run_cli(&[
            "session",
            "recover",
            "--project",
            PROJECT,
            "--session",
            field("session_id"),
            "--dry-run",
            "--json",
        ]);
        assert_eq!(before, snapshot());
        assert!(!h.data_dir().join("effects").exists());
        serde_json::from_slice::<serde_json::Value>(&result.stdout).unwrap()
    };
    let live = preview();
    assert!(group.child.try_wait().unwrap().is_none());
    assert_eq!(live["items"][0]["reason"], "recovery_tree_live", "{live}");
    drop(group);
    let dead = preview();
    assert_eq!(
        dead["items"][0]["reason"], "recovery_restart_pending",
        "{dead}"
    );
}

use wefton_contracts::platform_tree_records::{TreeCloseStatus, TreeLivenessStatus, WorkIdentity};
use wefton_sessions::session_command::restart::RecoveryPass;
use wefton_state_ports::store::{StorePort, StoredRecord};

struct HeldTurn {
    h: harness::Prod,
    work: WorkIdentity,
    message: String,
}

impl HeldTurn {
    fn interrupted(reserve: bool) -> Self {
        let h = harness::Prod::build(Some(transports));
        let message = queue(&h);
        kill_at_send(&h, !reserve);
        let mut scope = h.execution_inputs().platform_scope.clone();
        scope.project_id = Some(PROJECT.into());
        let services = h.handles();
        let pass = RecoveryPass {
            state: h.state_inputs().state.clone(),
            clock: h.execution_inputs().clock.clone(),
            services: &services,
            scope,
            root: h.data_dir(),
        };
        let turn = pass.interrupted(None).unwrap().pop().unwrap();
        let work = if reserve {
            let r = pass
                .decide(
                    &turn,
                    TreeLivenessStatus::Dead,
                    TreeCloseStatus::VerifiedDead,
                    false,
                )
                .unwrap();
            assert_eq!(r.items[0].reason_code, "recovery_restart_pending");
            pass.interrupted(None).unwrap().pop().unwrap().work
        } else {
            turn.work
        };
        Self { h, work, message }
    }
    fn orphan(&self) -> (RuntimeGroup, u32, String) {
        orphan(
            &self.h,
            format!("work:{}/{}", self.work.run_id, self.work.attempt_id),
            self.work.owner_epoch,
        )
    }
    fn held() -> Self {
        let fixture = Self::interrupted(false);
        let (mut group, descendant, _) = fixture.orphan();
        fixture.hold();
        assert!(group.observed_exit(descendant, Duration::from_secs(2)));
        fixture
    }
    fn hold(&self) {
        with_server(&self.h, |s| assert_eq!(s["hold_count"], 1));
    }
    fn store(&self) -> &dyn StorePort {
        self.h.state_inputs().state.project_store(PROJECT).unwrap()
    }
    fn snapshot(&self) -> Vec<Vec<StoredRecord>> {
        [
            "recovery_work_scope",
            "recovery_dispatch_claims",
            HOLDS,
            "messages",
            "tasks_messages_recovery",
            "audit-obligations",
            "lifecycle-trees",
            wefton_state_ports::stall_zero::DISPATCHES,
            "budget-attempt-map",
            "recovery-held-trees",
            wefton_state_ports::stall_zero::ENDS,
            wefton_state_ports::stall_zero::EVENTS,
            wefton_state_ports::stall_zero::EVENT_HEAD,
        ]
        .iter()
        .map(|c| self.store().list(c, &|_| true).unwrap())
        .collect()
    }
    fn args<'a>(&'a self, outcome: &'a str) -> Vec<&'a str> {
        vec![
            "session",
            "release",
            "--project",
            PROJECT,
            "--actor",
            ACTOR,
            "--work",
            &self.message,
            "--outcome",
            outcome,
            "--reason",
            "checked",
        ]
    }
    fn release(&self, outcome: &str) -> serde_json::Value {
        let mut args = self.args(outcome);
        args.push("--json");
        let result = self.h.run_cli(&args);
        serde_json::from_slice(&result.stdout)
            .unwrap_or_else(|_| panic!("{} {}", result.stdout_str(), result.stderr_str()))
    }
    fn refused(&self, reason: &str) {
        let before = self.snapshot();
        let result = self.release("abandoned");
        assert_eq!(result["reason"], reason, "{result}");
        let line = self.h.run_cli(&self.args("abandoned"));
        assert_eq!(line.status.code(), Some(6));
        assert_eq!(
            line.stdout_str().trim(),
            format!("{reason} {}", result["message"].as_str().unwrap())
        );
        assert!(line.stdout_str().contains(" / "));
        assert_eq!(before, self.snapshot());
    }
    fn check_retired(&self, outcome: &str) {
        let rows = self.snapshot();
        let scope = &rows[0][0].fields;
        assert!(
            scope.get("activeAttemptId") == Some(&JsonValue::Null)
                && !scope.contains_key("claimIntent")
        );
        assert_eq!(
            scope["ownerEpoch"],
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                self.work.owner_epoch + 1
            ))
        );
        let claim = &rows[1]
            .iter()
            .find(|c| c.id == self.work.attempt_id)
            .unwrap()
            .fields;
        assert_eq!(claim["status"], text("retired"));
        for (key, value) in [
            ("releaseActor", ACTOR),
            ("releaseReason", "checked"),
            ("outcome", outcome),
        ] {
            assert_eq!(claim[key], text(value));
            assert_eq!(rows[2][0].fields[key], text(value));
        }
        assert_eq!(rows[2][0].fields["releaseId"], claim["releaseId"]);
        let msg = &rows[3]
            .iter()
            .find(|m| m.id == self.message)
            .unwrap()
            .fields;
        assert_eq!(
            msg["delivery_state"],
            text(if outcome == "settled" {
                "ACKNOWLEDGED"
            } else {
                "WITHDRAWN"
            })
        );
        assert_eq!(msg["outcome"], text(outcome));
        assert_eq!(msg["releaseId"], claim["releaseId"]);
        assert!(!rows[8].is_empty());
        for entry in &rows[8] {
            assert_eq!(entry.fields["reconciled"], JsonValue::Bool(true));
            assert_eq!(
                entry.fields["state"],
                text(if self.work.predecessor_attempt_id.is_some() {
                    "not_sent"
                } else {
                    "settled"
                })
            );
        }
        for row in &rows[7] {
            let snapshot: wefton_contracts::stall_zero::LivenessSnapshotV1 =
                wefton_state_ports::stall_zero::decode(row).unwrap();
            if snapshot.dispatch.message_id.as_ref() == Some(&self.message) {
                assert_eq!(
                    snapshot.dispatch.phase,
                    wefton_contracts::stall_zero::DispatchPhase::Ended
                );
            }
        }
    }
    fn start(&self) -> Result<(), WeftonError> {
        let mut req = harness::sessions::host_request(WORKER, PROJECT, "human:operator");
        req.run_id = Some(self.work.run_id.clone());
        req.model = Some("gpt-5.6-terra".into());
        req.effort = Some("low".into());
        req.fresh = true;
        self.h.run_host(&req).map(|_| ())
    }
}

fn reuse(outcome: &str) {
    let f = HeldTurn::held();
    let result = f.release(outcome);
    assert_eq!(result["reason"], "recovery_released", "{result}");
    f.check_retired(outcome);
    assert!(result["message"].as_str().unwrap().contains("new message"));
    if outcome == "settled" {
        // Older run records can still refer to the terminal message.
        f.store()
            .insert(
                "runs",
                &wefton_state_ports::store::InsertRecord {
                    id: f.work.run_id.clone(),
                    fields: [
                        ("projectId".into(), text(PROJECT)),
                        ("agentId".into(), text(WORKER)),
                        ("status".into(), text("queued")),
                        ("runId".into(), text(&f.work.run_id)),
                        ("requestMessageId".into(), text(&f.message)),
                    ]
                    .into(),
                },
            )
            .unwrap();
    }
    let next = queue_message(&f.h, "another");
    f.start().unwrap();
    let effects = std::fs::read_to_string(f.h.data_dir().join("effects")).unwrap();
    assert_eq!(
        effects.lines().collect::<Vec<_>>(),
        [f.message.as_str(), next.as_str()]
    );
    let claims = f.snapshot();
    assert!(
        claims[1]
            .iter()
            .any(|r| r.id != f.work.attempt_id && r.fields["runId"] == text(&f.work.run_id))
    );
}
#[test]
fn rec03_release_abandoned_reuses_run() {
    reuse("abandoned")
}
#[test]
fn rec03_release_settled_reuses_run() {
    reuse("settled")
}
#[test]
fn rec03_release_unlaunched_successor() {
    let f = HeldTurn::interrupted(true);
    f.hold();
    assert_eq!(f.snapshot()[3][0].fields["delivery_state"], text("QUEUED"));
    let result = f.release("abandoned");
    assert_eq!(result["reason"], "recovery_released", "{result}");
    let guidance = result["message"].as_str().unwrap();
    assert!(
        guidance.contains("--model")
            && guidance.contains("--effort")
            && guidance.contains("--fresh"),
        "{guidance}"
    );
    assert!(guidance.contains("重新指定"), "{guidance}");
    f.check_retired("abandoned");
    let new = queue_message(&f.h, "next");
    f.start().unwrap();
    assert_eq!(
        std::fs::read_to_string(f.h.data_dir().join("effects"))
            .unwrap()
            .trim(),
        new
    );
}
/// The successor was launched and then interrupted: it has its own journal
/// row and a predecessor. The row is written here as a launch leaves it.
#[test]
fn rec03_release_launched_successor() {
    let f = HeldTurn::interrupted(true);
    f.hold();
    let old = f.work.predecessor_attempt_id.clone().unwrap();
    // The restart decision keeps the predecessor's journal fields.
    let decision = f
        .store()
        .get("recovery-decisions", &format!("restart:{old}"))
        .unwrap()
        .unwrap();
    let JsonValue::Object(mut fields) = decision.fields["intent"].clone() else {
        panic!("decision without intent")
    };
    fields.insert("attempt_id".into(), text(&f.work.attempt_id));
    fields.insert(
        "owner_epoch".into(),
        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
            f.work.owner_epoch,
        )),
    );
    #[cfg(feature = "stall-zero-a")]
    let JsonValue::String(dispatch_id) = &fields["dispatch_id"] else {
        panic!("launched successor must remain linked to the ledger")
    };
    #[cfg(feature = "stall-zero-a")]
    let ledger = f
        .store()
        .get(wefton_state_ports::stall_zero::DISPATCHES, dispatch_id)
        .unwrap()
        .unwrap();
    #[cfg(feature = "stall-zero-a")]
    let snapshot: wefton_contracts::stall_zero::LivenessSnapshotV1 =
        wefton_state_ports::stall_zero::decode(&ledger).unwrap();
    #[cfg(feature = "stall-zero-a")]
    fields.insert(
        "generation".into(),
        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
            snapshot.dispatch.generation,
        )),
    );
    let id = format!("dispatch:{}", f.work.attempt_id);
    f.store()
        .insert(
            "tasks_messages_recovery",
            &wefton_state_ports::store::InsertRecord {
                id: id.clone(),
                fields,
            },
        )
        .unwrap();
    // The launched successor left a process tree, which has ended since.
    let (group, _, _) = f.orphan();
    drop(group);
    let result = f.release("abandoned");
    assert_eq!(result["reason"], "recovery_released", "{result}");
    let row = f.store().get("tasks_messages_recovery", &id).unwrap();
    assert_eq!(row.unwrap().fields["settled"], JsonValue::Bool(true));
    let message = f.store().get("messages", &f.message).unwrap().unwrap();
    assert_eq!(message.fields["delivery_state"], text("WITHDRAWN"));
}

/// A second release (or a run) holds the locks: refused as busy, not as a
/// running process tree, and nothing changes.
#[test]
fn rec03_release_busy() {
    let f = HeldTurn::held();
    let guard = wefton_lifecycle::supervisor::SessionReleaseGuard::acquire(
        f.h.state_inputs().state.as_ref(),
        &f.work,
    )
    .unwrap()
    .unwrap();
    f.refused("recovery_busy");
    drop(guard);
    assert_eq!(f.release("abandoned")["reason"], "recovery_released");
}

#[test]
fn rec03_release_new_owner() {
    let f = HeldTurn::held();
    let row = &f.snapshot()[0][0];
    for (key, value) in [
        ("activeAttemptId", text("newer")),
        (
            "ownerEpoch",
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(2)),
        ),
    ] {
        f.store()
            .update("recovery_work_scope", &row.id, None, &mut |r| {
                r.fields = row.fields.clone();
                r.fields.insert(key.into(), value.clone());
                Ok(None)
            })
            .unwrap();
        f.refused("recovery_owner_stale");
    }
}
#[test]
fn rec03_release_live_owner() {
    let f = HeldTurn::interrupted(false);
    f.hold();
    let (mut group, _, _) = f.orphan();
    f.refused("recovery_tree_live");
    assert!(group.child.try_wait().unwrap().is_none());
    drop(group);
    let result = f.release("abandoned");
    assert_eq!(result["reason"], "recovery_released", "{result}");
    f.check_retired("abandoned");
}
#[test]
fn rec03_release_unconfirmed() {
    let f = HeldTurn::interrupted(false);
    f.hold();
    f.refused("recovery_tree_unconfirmed");
}
#[test]
fn rec03_release_foreign() {
    let f = HeldTurn::held();
    f.store()
        .update(
            "recovery_dispatch_claims",
            &f.work.attempt_id,
            None,
            &mut |r| {
                let Some(JsonValue::Object(scope)) = r.fields.get_mut("scope") else {
                    panic!()
                };
                scope.insert("userIdentity".into(), text("other"));
                Ok(None)
            },
        )
        .unwrap();
    f.refused("recovery_identity_foreign");
}
#[test]
fn rec03_release_fences_late_write() {
    let f = HeldTurn::held();
    assert_eq!(f.release("settled")["reason"], "recovery_released");
    use wefton_messages::tasks_messages::recovery_ops::{recovery_audit, recovery_fence};
    use wefton_state_ports::store::{AuditedChange, InsertRecord};
    let before = f.snapshot();
    let err = f
        .store()
        .commit_audited_at_head(
            &[
                recovery_fence(&f.work),
                AuditedChange::Insert {
                    collection: "recovery-decisions".into(),
                    record: InsertRecord {
                        id: "late".into(),
                        fields: [("work".into(), text(&f.message))].into(),
                    },
                },
            ],
            &[recovery_audit("recovery.decision", "late", PROJECT, Default::default()).unwrap()],
        )
        .unwrap_err();
    assert_eq!(before, f.snapshot());
    assert!(
        f.store()
            .get("recovery-decisions", "late")
            .unwrap()
            .is_none()
    );
    assert_eq!(err.details["reason"], text("claim_lost"));
    assert!(
        !wefton_sessions::sessions::recovery_identity::release_claim(&f.work, f.store()).unwrap()
    );
}
#[test]
fn rec03_release_only_once() {
    let f = HeldTurn::held();
    assert_eq!(f.release("abandoned")["reason"], "recovery_released");
    f.refused("recovery_release_not_held");
    f.check_retired("abandoned");
}
#[test]
fn rec03_release_held_run_explains_command() {
    let f = HeldTurn::held();
    let before = f.snapshot();
    assert!(
        !wefton_sessions::sessions::recovery_identity::release_claim(&f.work, f.store()).unwrap()
    );
    let mut next = f.work.clone();
    next.attempt_id.push_str("-other");
    let conflict =
        wefton_sessions::sessions::recovery_identity::claim_work(&next, f.store()).unwrap_err();
    assert_eq!(conflict.details["reason"], text("recovery_run_held"));
    assert_eq!(before, f.snapshot());
    queue_message(&f.h, "next");
    let e = f.start().unwrap_err();
    assert_eq!(e.details["reason"], text("recovery_run_held"), "{e:?}");
    assert!(
        e.message.contains("session release")
            && e.message.contains(" / ")
            && e.message.contains("暫停")
    );
}
#[test]
fn rec03_release_kill_during_commit() {
    let f = HeldTurn::held();
    let before = f.snapshot();
    let dir = f.h.data_dir().join("projects").join(PROJECT);
    let db = rusqlite::Connection::open(dir.join("wefton.db")).unwrap();
    db.execute_batch("CREATE TABLE spill(body BLOB);
        CREATE TRIGGER pause_release BEFORE UPDATE ON records WHEN NEW.collection='recovery-holds'
        BEGIN
            INSERT INTO spill VALUES(zeroblob(8388608));
            SELECT max(n) FROM (WITH RECURSIVE wait(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM wait WHERE n<100000000) SELECT n FROM wait);
        END;
        PRAGMA wal_checkpoint(TRUNCATE);").unwrap();
    let mut child = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args(f.args("settled"))
        .arg("--data-dir")
        .arg(f.h.data_dir())
        .spawn()
        .unwrap();
    let start = std::time::Instant::now();
    let wal = dir.join("wefton.db-wal");
    let reached = loop {
        if std::fs::metadata(&wal).is_ok_and(|m| m.len() > 3 * 1024 * 1024) {
            break true;
        }
        if child.try_wait().unwrap().is_some() || start.elapsed() > Duration::from_secs(60) {
            break false;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    assert!(child.id() > 1);
    let _ = child.kill();
    child.wait().unwrap();
    assert!(reached);
    db.execute_batch("DROP TRIGGER pause_release; DROP TABLE spill;")
        .unwrap();
    assert_eq!(before, f.snapshot());
    assert!(
        !std::fs::read_to_string(f.h.data_dir().join(wefton_foundation::AUDIT_LOG_FILE))
            .unwrap()
            .contains("recovery.release")
    );
    assert_eq!(f.release("settled")["reason"], "recovery_released");
    f.check_retired("settled");
}

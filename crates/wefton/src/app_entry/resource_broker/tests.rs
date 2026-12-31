use super::*;
use serde_json::json;
use std::io::{BufRead, BufReader, Read, Write};
use std::sync::atomic::AtomicU64;
use wefton_contracts::platform_tree_records::WorkIdentity;
use wefton_contracts::stall_zero::{DispatchClaimV1, EndClass, TurnEndEvidenceV1, TurnSourceV1};
use wefton_contracts::stall_zero::{DispatchOrigin, DispatchPhase, DispatchV1, ResourceKind};
use wefton_execution_ports::clock::ClockPort;
use wefton_execution_ports::linux_launch_inputs::{
    LinuxAuthorizedValues, LinuxCredentialProjection, LinuxResourceMount,
};
use wefton_execution_ports::process::{ProcessSpawnRequest, SpawnControls};
use wefton_feature_ports::messages::MessageRecovery;
use wefton_state_ports::stall_zero::DispatchLedger;

#[test]
fn stall_zero_broker_ignores_wrong_nonce_and_oversized_frames() {
    let call = BrokerCallV1 {
        nonce: "test-nonce".into(),
        operation: BrokerOperation::Require,
        resource: ResourceKind::WindowsBuild,
        action: None,
    };
    let bad = json!({"version":1,"nonce":"incorrect","decision":"available","value":null});
    assert!(wire::decode_reply(&bad, &call).is_none());
    let refused = json!({"version":1,"nonce":"test-nonce","decision":"refused","value":"windows_grant_denied"});
    let reply = wire::decode_reply(&refused, &call).unwrap();
    match reply.outcome {
        BrokerOutcomeV1::Refused(refusal) => {
            assert_eq!(refusal.code, "windows_grant_denied");
            assert!(
                refusal.action.contains("windows_grant_next_action"),
                "{}",
                refusal.action
            );
            assert!(
                refusal.action.contains("authorized build grant"),
                "{}",
                refusal.action
            );
            assert!(
                refusal.action.contains("請向主機申請"),
                "{}",
                refusal.action
            );
        }
        other => panic!("expected refusal, got {other:?}"),
    }
    let (mut writer, mut reader) = UnixStream::pair().unwrap();
    writer.write_all(&vec![b'x'; 4096]).unwrap();
    assert_eq!(
        wire::read(&mut reader, Instant::now() + Duration::from_secs(1))
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidData
    );
}

#[test]
fn stall_zero_broker_open_past_deadline_reports_bilingual_unavailable() {
    let process: Arc<dyn ProcessPort> = Arc::new(
        wefton_process::tree_supervision::native_tree_supervisor(false),
    );
    let broker = NativeBroker(process);
    let handler: Arc<BrokerHandler> = Arc::new(|call| BrokerReplyV1 {
        nonce: call.nonce,
        outcome: BrokerOutcomeV1::Available,
    });
    let binding = BrokerBindingV1 {
        scope: GrantScopeV1 {
            project: "project-test".into(),
            dispatch_id: "dispatch-test".into(),
            generation: 1,
            resource: ResourceKind::WindowsBuild,
            seat: "test".into(),
            build_class: "test".into(),
            authority: "test".into(),
        },
    };
    let error = match broker.open(binding, handler, SystemTime::now() - Duration::from_secs(1)) {
        Ok(_) => panic!("past-deadline broker open must fail"),
        Err(error) => error,
    };
    assert!(
        error.message.contains("Windows grant broker unavailable"),
        "{}",
        error.message
    );
    assert!(
        error.message.contains("Windows 建置授權代理無法使用"),
        "{}",
        error.message
    );
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("windows_grant_unavailable".into()))
    );
}

#[test]
fn stall_zero_broker_waits_for_fresh_tree_proof_within_its_budget() {
    let until = Instant::now() + Duration::from_secs(2);
    let mut calls = 0;
    assert!(verify_before(until, |_| {
        calls += 1;
        (calls == 2).then_some(true)
    }));
    assert_eq!(calls, 2);
    assert!(!verify_before(until, |_| Some(false)));
    assert!(!verify_before(Instant::now(), |_| panic!(
        "expired proof budget"
    )));
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Scenario {
    Refused,
    Unavailable,
    Expired,
    Approved,
}

struct TestClock(AtomicU64);
impl ClockPort for TestClock {
    fn now(&self) -> SystemTime {
        SystemTime::now() + Duration::from_secs(self.0.load(Ordering::SeqCst))
    }
    fn sleep(&self, _: u64) {
        unreachable!()
    }
    fn reconcile_clock(
        &self,
        _: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        unreachable!()
    }
}

#[test]
fn stall_zero_retained_grant_refusal_is_durable_before_the_tool_receives_it() {
    retained_grant(Scenario::Refused);
}

#[test]
fn stall_zero_retained_grant_unavailable_is_durable_after_wrong_controller_reply() {
    retained_grant(Scenario::Unavailable);
}

#[test]
fn stall_zero_retained_grant_expiry_is_durable_and_never_consumes_the_stale_permit() {
    retained_grant(Scenario::Expired);
}

#[test]
fn stall_zero_retained_grant_consumes_once_and_replays_only_the_job_reference() {
    retained_grant(Scenario::Approved);
}

fn millis(time: SystemTime) -> u64 {
    time.duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_millis()
        .try_into()
        .unwrap()
}

struct ControllerSocket {
    path: std::path::PathBuf,
    identity: (u64, u64),
}

impl Drop for ControllerSocket {
    fn drop(&mut self) {
        if std::fs::symlink_metadata(&self.path)
            .is_ok_and(|m| m.file_type().is_socket() && (m.dev(), m.ino()) == self.identity)
        {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

fn retained_grant(scenario: Scenario) {
    const P: &str = "project_0123456789abcdef0123456789abcdef";
    const REQUESTER: &str = "human:test";
    const TOKEN: &str = "host-token-not-for-guest";
    let clock = Arc::new(TestClock(AtomicU64::new(0)));
    let binary = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("wefton");
    assert!(
        binary.is_file(),
        "build the real wefton CLI before running this test"
    );
    let temp = tempfile::tempdir_in("/tmp").unwrap();
    let root = temp.path().canonicalize().unwrap();
    let installed = root.join("wefton");
    std::fs::copy(binary, &installed).unwrap();
    std::fs::set_permissions(&installed, std::fs::Permissions::from_mode(0o755)).unwrap();
    let workspace = root.join("workspace");
    let data = root.join("state");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::create_dir(&data).unwrap();
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
    let protected = std::path::PathBuf::from(format!(
        "/run/user/{}/wefton-controller",
        rustix::process::geteuid().as_raw()
    ));
    match std::fs::DirBuilder::new().mode(0o700).create(&protected) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => panic!("protected controller directory unavailable: {error}"),
    }
    let dir = std::fs::symlink_metadata(&protected).unwrap();
    assert!(
        dir.is_dir() && dir.uid() == rustix::process::geteuid().as_raw() && dir.mode() & 0o077 == 0
    );
    let controller = protected.join(root.file_name().unwrap());
    let listener = UnixListener::bind(&controller).unwrap();
    let meta = std::fs::symlink_metadata(&controller).unwrap();
    let _controller_socket = ControllerSocket {
        path: controller.clone(),
        identity: (meta.dev(), meta.ino()),
    };
    let config = data.join("windows-build-controller.json");
    std::fs::write(
        &config,
        json!({
            "socket": controller, "uid": rustix::process::geteuid().as_raw(),
            "seat": "test", "build_class": "test", "authority":"controller-test", "runtime_actions": ["approved"],
        })
        .to_string(),
    )
    .unwrap();
    std::fs::set_permissions(config, std::fs::Permissions::from_mode(0o600)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let recorded = requests.clone();
    let grant_expires = millis(SystemTime::now() + Duration::from_secs(60));
    let peer = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(12);
        let operations: &[&str] = match scenario {
            Scenario::Refused => &["request", "consume", "release"],
            Scenario::Unavailable | Scenario::Approved => &["request", "consume"],
            Scenario::Expired => &["request", "release"],
        };
        for &op in operations {
            let mut socket = loop {
                match listener.accept() {
                    Ok((socket, _)) => break socket,
                    Err(error)
                        if error.kind() == io::ErrorKind::WouldBlock
                            && Instant::now() < deadline =>
                    {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    result => panic!("expected controller {op}: {result:?}"),
                }
            };
            socket
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut input = String::new();
            BufReader::new(&socket).read_line(&mut input).unwrap();
            let mut frame: serde_json::Value = serde_json::from_str(&input).unwrap();
            assert_eq!(frame["op"], op);
            assert_eq!(frame["scope"]["project"], P);
            assert_eq!(frame["scope"]["generation"], 1);
            recorded.lock().unwrap().push(op);
            match op {
                "request" => {
                    frame["decision"] = json!("granted");
                    frame["lease"] = json!(TOKEN);
                    frame["expires_ms"] = json!(grant_expires);
                }
                "consume" => {
                    assert_eq!(frame["lease"], TOKEN);
                    assert_eq!(frame["action"], "approved");
                    frame["decision"] = json!(if scenario == Scenario::Approved {
                        "started"
                    } else {
                        "denied"
                    });
                    if scenario == Scenario::Unavailable {
                        frame["id"] = json!("not-the-current-consume");
                    }
                    frame["job_ref"] = json!("job-1");
                }
                "release" => {
                    assert_eq!(frame["lease"], TOKEN);
                    frame["decision"] = json!("released");
                }
                _ => unreachable!(),
            }
            writeln!(socket, "{frame}").unwrap();
        }
    });
    let process: Arc<dyn ProcessPort> = Arc::new(
        wefton_process::tree_supervision::native_tree_supervisor(false),
    );
    let ports = super::super::grant_adapter::load(&data, process.clone());
    let state = {
        use wefton_feature_ports::{
            commands::GlobalContext,
            compose::{service_graph, service_handles},
        };
        let graph = service_graph(1).unwrap();
        let handles = Arc::new(service_handles(&graph));
        super::super::state_inputs::state_inputs(
            &GlobalContext {
                data_dir: data.clone(),
                data_source: "test".into(),
                actor: None,
                project: None,
                json_output: false,
                platform: "linux".into(),
            },
            &handles,
        )
        .unwrap()
        .0
        .state
    };
    state
        .store()
        .insert(
            "projects",
            &wefton_state_ports::store::InsertRecord {
                id: P.into(),
                fields: [
                    ("name".into(), JsonValue::String("broker-test".into())),
                    (
                        "createdAt".into(),
                        JsonValue::String("2026-01-01T00:00:00.000Z".into()),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    let project = state.project_store(P).unwrap();
    let ledger = DispatchLedger::new(project, P);
    let at = millis(clock.now());
    let dispatch = DispatchV1 {
        project: P.into(),
        dispatch_id: "dispatch-test".into(),
        request_id: "request".into(),
        intent_digest: "intent".into(),
        requester: REQUESTER.into(),
        target: "agent:test".into(),
        task_id: None,
        message_id: None,
        run_id: Some("run-test".into()),
        model: None,
        effort: None,
        parent_id: None,
        origin: DispatchOrigin::AskRun,
        grant_requirement: Some(ResourceKind::WindowsBuild),
        created_at: at,
        admit_by: at + 180_000,
        generation: 1,
        phase: DispatchPhase::Queued,
    };
    ledger.reserve(dispatch, Vec::new()).unwrap();
    let source = TurnSourceV1::Direct;
    let running = ledger
        .compare_and_swap(
            "dispatch-test",
            1,
            &mut |row| {
                row.dispatch.phase = DispatchPhase::Running;
                row.source = Some(source.clone());
                row.lease_until = Some(at + 180_000);
                Ok(())
            },
            Vec::new(),
        )
        .unwrap();
    let claim = DispatchClaimV1 {
        dispatch: running.dispatch,
        source,
    };
    let finalizer = wefton_messages::tasks_messages::recovery_settlement::production_settlement(
        state.clone(),
        clock.clone(),
    );
    let turn = wefton_sessions::session_command::open_bound_resource(
        state.clone(),
        clock.clone(),
        Arc::new(
            move |claim: &DispatchClaimV1, evidence: TurnEndEvidenceV1| {
                finalizer.finish_dispatch_failure(claim, evidence)
            },
        ),
        &ports,
        &claim,
    )
    .unwrap();
    let session = turn.session();
    let command =
        "/run/wefton-resource/bin/wefton resource require windows-build --action approved";
    let shell = format!(
        "IFS= read -r gate && [ \"$gate\" = go ] && [ ! -S \"$1\" ] && [ ! -S \"/host$1\" ] && {command}{}",
        if scenario == Scenario::Approved {
            format!(" && {command}")
        } else {
            String::new()
        }
    );
    let guest_cwd = std::path::PathBuf::from("/work");
    let authorization = LinuxAuthorizedValues {
        host_cwd: workspace.clone(),
        runtime_cwd: guest_cwd.clone(),
        state_identity: "fixture-state".into(),
        mounts: Vec::new(),
        credential: LinuxCredentialProjection {
            store_access_ref: String::new(),
            destination: Default::default(),
            state_link: Default::default(),
            link_target: Default::default(),
        },
        launcher_environment: Default::default(),
        runtime_environment: Default::default(),
    };
    let binary_meta = std::fs::metadata(&installed).unwrap();
    let host_view = scenario == Scenario::Refused;
    let masks = [wefton_contracts::isolation_plan::MountPlanEntry {
        source: String::new(),
        target: "/host/home".into(),
        access: wefton_contracts::isolation_plan::MountAccess::MaskDirectory,
        alias: None,
    }];
    let data = std::env::temp_dir();
    let mounts = &mut wefton_isolation_backends::bwrap_launch::scoped_mounts(
        &workspace,
        host_view
            .then(|| wefton_isolation_backends::bwrap_launch::HostView::new(&masks, None, &data)),
        &installed,
        false,
        &[],
        &guest_cwd,
    )
    .unwrap();
    let mount = LinuxResourceMount {
        binding: session.launch_binding().clone(),
        cli: installed,
        cli_identity: format!("{}:{}", binary_meta.dev(), binary_meta.ino()),
    };
    wefton_isolation_backends::resource_mount::append(
        mounts,
        &mount,
        &workspace,
        &guest_cwd,
        &data,
        &[],
    )
    .unwrap();
    wefton_isolation_backends::bwrap_launch::seal_outer_mounts(mounts);
    let mut platform = wefton_host_state::platform_scope::platform_scope(&data).unwrap();
    platform.project_id = Some(P.into());
    let work = WorkIdentity {
        interface_revision: wefton_contracts::platform_records::interface_revision(),
        schema_version: wefton_contracts::platform_records::schema_version(),
        request_id: "resource-test".into(),
        scope: platform,
        reason_code: "test".into(),
        project_id: P.into(),
        agent_id: "agent-test".into(),
        run_id: "run-test".into(),
        session_id: "session-test".into(),
        turn_id: None,
        attempt_id: "attempt-test".into(),
        request_message_ids: Vec::new(),
        task_ids: Vec::new(),
        runtime_id: "test".into(),
        mode: "read".into(),
        context_identity_ref: "test-context".into(),
        owner_epoch: 1,
        checkpoint_ref: None,
        stop_intent_revision: 0,
        predecessor_attempt_id: None,
    };
    let deadline = PlatformDeadline {
        operation_id: "resource-test".into(),
        phase: "test".into(),
        remaining_ms: 8_000,
        absolute_not_after_utc: None,
        clock_evidence: ClockEvidence::Unconfirmed,
    };
    let outer =
        wefton_isolation_backends::bwrap_launch::OuterProbe::new(Path::new("/usr/bin/bwrap"))
            .unwrap();
    let info_fd = outer.control();
    let mut handle = wefton_isolation_backends::bwrap_launch::spawn_bwrap_scoped(
        &wefton_isolation_backends::launch_table::Launch::browser(),
        process.as_ref(),
        &ProcessSpawnRequest {
            command: "/usr/bin/bwrap".into(),
            argv: [
                "--unshare-net",
                "--clearenv",
                "--chdir",
                "/work",
                "--info-fd",
                &info_fd.target.to_string(),
                "--",
                "/bin/sh",
                "-c",
                &shell,
                "sh",
                controller.to_str().unwrap(),
            ]
            .map(str::to_owned)
            .into(),
            cwd: workspace,
            environment: Default::default(),
            controls: SpawnControls {
                inherited_fds: vec![info_fd],
                ..SpawnControls::none()
            },
            deadline: deadline.clone(),
        },
        mounts,
        &work,
        "test-work-ref",
        wefton_isolation_backends::bwrap_launch::ScopeLimits::from_policy("6g", 256, 2.0).unwrap(),
    )
    .into_result()
    .unwrap();
    assert!(
        outer.verify(
            handle.tree.root_pid,
            &authorization,
            false,
            host_view,
            true,
            Duration::from_secs(5),
            Some(&mount),
        ),
        "retained outer verifier must prove the exact socket and installed CLI mounts"
    );
    session.bind_tree(&handle.tree).unwrap();
    let mut outsider =
        wire::connect(session.launch_binding().pinned_socket.to_str().unwrap()).unwrap();
    let request = BrokerCallV1 {
        nonce: "outsider".into(),
        operation: BrokerOperation::Require,
        resource: ResourceKind::WindowsBuild,
        action: None,
    };
    let end = Instant::now() + Duration::from_millis(500);
    let _ = wire::write(&mut outsider, &wire::call(&request), end);
    assert!(wire::read(&mut outsider, end).is_err());
    assert_eq!(*requests.lock().unwrap(), ["request"]);
    assert!(ledger.end("dispatch-test").unwrap().is_none());
    if scenario == Scenario::Expired {
        clock.0.store(61, Ordering::SeqCst);
    }
    handle.stdin.write_all(b"go\n").unwrap();
    drop(handle.stdin);
    let exit = process
        .wait_exit(&handle.tree, &deadline)
        .unwrap()
        .expect("guest CLI exited");
    let mut stderr = String::new();
    let mut stdout = String::new();
    handle.stderr.read_to_string(&mut stderr).unwrap();
    handle.stdout.read_to_string(&mut stdout).unwrap();
    assert!(!stderr.contains(TOKEN) && !stdout.contains(TOKEN));
    let reason = match scenario {
        Scenario::Refused => Some("windows_grant_denied"),
        Scenario::Unavailable => Some("windows_grant_unavailable"),
        Scenario::Expired => Some("windows_grant_timeout"),
        Scenario::Approved => None,
    };
    if let Some(reason) = reason {
        assert_eq!(exit.exit_code, Some(1), "{stderr}");
        assert!(stderr.contains(reason), "{scenario:?}: {stderr}");
        let end = ledger
            .end("dispatch-test")
            .unwrap()
            .expect("guest receives only a persisted refusal");
        assert_eq!(end.evidence.class, EndClass::Blocked);
        assert_eq!(end.evidence.reason, reason);
        assert_eq!(end.requester, REQUESTER);
        assert_eq!(end.project_seq, 1);
        let need = end.evidence.need.unwrap();
        assert_eq!(need.authority, "controller-test");
        assert_eq!(need.scope, format!("{P}:test:test"));
        assert!(need.next_action.contains("authorized Windows build grant"));
        assert!(need.next_action.contains("取得授權的 Windows 建置許可"));
        assert!(need.next_action.contains("windows_grant_next_action"));
        assert_eq!(ledger.event_head().unwrap(), 1);
    } else {
        assert_eq!(exit.exit_code, Some(0), "{stderr}");
        assert_eq!(stdout.matches("Windows build started job-1.").count(), 2);
        assert_eq!(stdout.matches("已啟動 Windows 建置").count(), 2);
        assert!(ledger.end("dispatch-test").unwrap().is_none());
    }
    let endpoint = session.launch_binding().pinned_socket.clone();
    drop(turn);
    peer.join().unwrap();
    assert!(!endpoint.exists());
    assert_eq!(
        requests
            .lock()
            .unwrap()
            .iter()
            .filter(|op| **op == "consume")
            .count(),
        usize::from(scenario != Scenario::Expired)
    );
}

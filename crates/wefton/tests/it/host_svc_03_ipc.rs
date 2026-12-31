//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use crate::harness;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};
use wefton::app_entry::host_service_cli;
use wefton::app_entry::host_service_ipc::{
    HostServiceClient, ServeOptions, SuperviseOptions, WireResponse, build_supervisor, serve,
    socket_path, supervise_child, verify_response_peer_pid,
};
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline, PlatformScope};
use wefton_feature_ports::lifecycle::{LifecycleClaimAcquireRequest, LifecycleService};
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_lifecycle::relaunch_ledger::default_relaunch_policy;
use wefton_lifecycle::thin_client::{MAX_FRAME_BYTES, PROTOCOL_VERSION};

const PROJECT: &str = "project_a17c0300112233445566778899aabbcc";
const OTHER_PROJECT: &str = "project_a17c0300112233445566778899aabbdd";
const LEADER: &str = "agent_a17c0300112233445566778899aabb01";
const WORKER: &str = "agent_a17c0300112233445566778899aabb02";

fn wait_for_ready(ready: &std::path::Path) -> u32 {
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        if let Ok(text) = fs::read_to_string(ready)
            && let Ok(pid) = text.trim().parse::<u32>()
        {
            return pid;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    panic!("host-service ready file did not appear in time");
}

#[test]
fn linux_unix_socket_lifecycle_roundtrip_auth_isolation_and_stop() {
    let h = harness::Prod::new();
    h.seed_session_host(PROJECT, LEADER, WORKER);
    h.state_inputs()
        .state
        .store()
        .insert(
            "projects",
            &wefton_state_ports::store::InsertRecord {
                id: OTHER_PROJECT.into(),
                fields: Default::default(),
            },
        )
        .expect("seed other project");
    let data_dir = h.state_inputs().data_dir.clone();
    let ready_file = data_dir.join("host-service.ready");

    // Before server starts, thin client reports service not running.
    let before = HostServiceClient::new(&data_dir).health().unwrap_err();
    assert_eq!(before.code, ErrorCode::NotFound);
    assert_eq!(
        before.details.get("reason"),
        Some(&JsonValue::String("host_service_not_running".into()))
    );

    let shutdown = Arc::new(AtomicBool::new(false));
    let serve_result = std::thread::scope(|scope| {
        let state = h.state_inputs();
        let execution = h.execution_inputs();
        let handles = h.handles();
        let handles_clone = handles.clone();
        let ready_clone = ready_file.clone();
        let shutdown_clone = shutdown.clone();
        let server_thread = scope.spawn(move || {
            serve(
                state,
                execution,
                &handles_clone,
                ServeOptions {
                    project_id: PROJECT.into(),
                    idle_timeout: Some(Duration::from_secs(15)),
                    ready_file: Some(ready_clone),
                    shutdown: shutdown_clone,
                    parent_binding: None,
                    resume_stop_intent: false,
                },
            )
        });

        let server_pid = wait_for_ready(&ready_file);
        assert_eq!(server_pid, std::process::id());

        // Verify per-user restrictive permissions (0o700 dir, 0o600 socket).
        let sock = socket_path(&data_dir);
        let dir_mode = fs::symlink_metadata(sock.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        let sock_mode = fs::symlink_metadata(&sock).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700, "socket directory must be 0o700");
        assert_eq!(sock_mode, 0o600, "socket file must be 0o600");

        // Duplicate serve on same data dir must fail closed with Conflict.
        let dup = serve(
            state,
            execution,
            &handles,
            ServeOptions {
                project_id: PROJECT.into(),
                idle_timeout: Some(Duration::from_secs(2)),
                ready_file: None,
                shutdown: Arc::new(AtomicBool::new(false)),
                parent_binding: None,
                resume_stop_intent: false,
            },
        )
        .unwrap_err();
        assert_eq!(dup.code, ErrorCode::Conflict);
        assert_eq!(
            dup.details.get("reason"),
            Some(&JsonValue::String("host_service_already_running".into()))
        );

        let client = HostServiceClient::new(&data_dir);

        // Health probe via same-UID authenticated thin client.
        match client.health().expect("health ok") {
            WireResponse::Health {
                protocol_version,
                server_pid: pid,
                boot_identity,
            } => {
                assert_eq!(protocol_version, PROTOCOL_VERSION);
                assert_eq!(pid, server_pid);
                assert!(!boot_identity.is_empty());
            }
            other => panic!("unexpected health response: {other:?}"),
        }

        // Project-scoped status & trees show the running host-service tree.
        match client.status(PROJECT).expect("status ok") {
            WireResponse::Status {
                project_id,
                registered_trees,
                stop_intent_revision,
                ..
            } => {
                assert_eq!(project_id, PROJECT);
                assert_eq!(stop_intent_revision, 0);
                assert_eq!(registered_trees.len(), 1);
                assert_eq!(registered_trees[0].root_pid, server_pid);
            }
            other => panic!("unexpected status response: {other:?}"),
        }
        match client.trees(PROJECT).expect("trees ok") {
            WireResponse::Trees { project_id, trees } => {
                assert_eq!(project_id, PROJECT);
                assert_eq!(trees.len(), 1);
                assert_eq!(trees[0].tree_id, format!("host-service:{PROJECT}"));
            }
            other => panic!("unexpected trees response: {other:?}"),
        }
        match client.relaunch(PROJECT).expect("relaunch ok") {
            WireResponse::Relaunch {
                project_id,
                summary,
                attempts,
                history_truncated,
            } => {
                assert!(!history_truncated);
                assert_eq!(project_id, PROJECT);
                assert_eq!(summary.total_attempts, 0);
                assert!(attempts.is_empty());
            }
            other => panic!("unexpected relaunch response: {other:?}"),
        }

        // Cross-project isolation: ALL project-scoped queries (Status, Trees, Relaunch, Stop)
        // for OTHER_PROJECT MUST be refused with Forbidden / host_service_project_mismatch!
        for (label, resp) in [
            (
                "status",
                client.status(OTHER_PROJECT).expect("status wire error"),
            ),
            (
                "trees",
                client.trees(OTHER_PROJECT).expect("trees wire error"),
            ),
            (
                "relaunch",
                client.relaunch(OTHER_PROJECT).expect("relaunch wire error"),
            ),
            ("stop", client.stop(OTHER_PROJECT).expect("stop wire error")),
        ] {
            match resp {
                WireResponse::Error { code, reason, .. } => {
                    assert_eq!(code, "Forbidden", "{label} mismatch must be Forbidden");
                    assert_eq!(reason, "host_service_project_mismatch", "{label} reason");
                }
                other => panic!("expected Forbidden project mismatch for {label}, got {other:?}"),
            }
        }

        // Oversized frame header is rejected cleanly without crashing server.
        {
            let mut raw = UnixStream::connect(&sock).expect("connect raw");
            raw.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let oversized = ((MAX_FRAME_BYTES as u32) + 1).to_be_bytes();
            raw.write_all(&oversized).expect("write oversized header");
            let mut resp_len = [0u8; 4];
            raw.read_exact(&mut resp_len).expect("read error length");
            let len = u32::from_be_bytes(resp_len) as usize;
            assert!(len > 0 && len <= MAX_FRAME_BYTES);
            let mut buf = vec![0u8; len];
            raw.read_exact(&mut buf).expect("read error body");
            let wire: WireResponse = serde_json::from_slice(&buf).expect("parse wire error");
            match wire {
                WireResponse::Error { reason, .. } => {
                    assert_eq!(reason, "host_service_frame_too_large");
                }
                other => panic!("expected frame_too_large, got {other:?}"),
            }
        }

        // Server is still healthy after malformed client; now stop cleanly.
        assert!(matches!(
            client.health().unwrap(),
            WireResponse::Health { .. }
        ));
        match client.stop(PROJECT).expect("stop ok") {
            WireResponse::Stopped {
                project_id,
                stop_intent_revision,
                ..
            } => {
                assert_eq!(project_id, PROJECT);
                assert!(stop_intent_revision >= 1);
            }
            other => panic!("unexpected stop response: {other:?}"),
        }

        server_thread.join().expect("server thread joined")
    });
    serve_result.expect("serve exited cleanly");

    // Socket unlinked and lifecycle-trees empty after clean stop.
    assert!(!socket_path(&data_dir).exists(), "socket must be unlinked");
    let rows = h
        .state_inputs()
        .state
        .project_store(PROJECT)
        .unwrap()
        .list("lifecycle-trees", &|_| true)
        .unwrap();
    assert!(rows.is_empty(), "lifecycle-trees must be empty after stop");
    let after = HostServiceClient::new(&data_dir).health().unwrap_err();
    assert_eq!(after.code, ErrorCode::NotFound);
}

#[test]
fn linux_unix_socket_refuses_symlink_in_socket_path() {
    let h = harness::Prod::new();
    h.seed_session_host(PROJECT, LEADER, WORKER);
    let data_dir = h.state_inputs().data_dir.clone();
    let sock = socket_path(&data_dir);
    fs::create_dir_all(sock.parent().unwrap()).unwrap();
    let decoy = data_dir.join("decoy");
    fs::write(&decoy, b"decoy").unwrap();
    symlink(&decoy, &sock).unwrap();

    let client_err = HostServiceClient::new(&data_dir).health().unwrap_err();
    assert_eq!(client_err.code, ErrorCode::Forbidden);
    assert_eq!(
        client_err.details.get("reason"),
        Some(&JsonValue::String("host_service_symlink_refused".into()))
    );

    let server_err = serve(
        h.state_inputs(),
        h.execution_inputs(),
        &h.handles(),
        ServeOptions {
            project_id: PROJECT.into(),
            idle_timeout: Some(Duration::from_secs(1)),
            ready_file: None,
            shutdown: Arc::new(AtomicBool::new(false)),
            parent_binding: None,
            resume_stop_intent: false,
        },
    )
    .unwrap_err();
    assert_eq!(server_err.code, ErrorCode::Forbidden);
    assert_eq!(
        server_err.details.get("reason"),
        Some(&JsonValue::String("host_service_symlink_refused".into()))
    );
}

#[test]
fn host_service_cli_emits_bilingual_help_and_usage_errors() {
    let mut out = Vec::new();
    let mut err = Vec::new();
    let help_argv = vec!["host-service".to_string(), "--help".to_string()];
    let code = host_service_cli::run(&help_argv, &mut out, &mut err);
    assert_eq!(code, std::process::ExitCode::SUCCESS);
    let help_text = String::from_utf8(out).unwrap();
    assert!(help_text.contains("Usage: wefton host-service"));
    assert!(help_text.contains("用法：wefton host-service"));

    let mut out2 = Vec::new();
    let mut err2 = Vec::new();
    let bad_argv = vec!["host-service".to_string(), "status".to_string()];
    let bad_code = host_service_cli::run(&bad_argv, &mut out2, &mut err2);
    assert_eq!(bad_code, std::process::ExitCode::from(2));
    let err_text = String::from_utf8(err2).unwrap();
    assert!(err_text.contains("requires --project"));
    assert!(err_text.contains("需要 --project"));

    // Unknown flag and flag-as-value must be rejected with usage exit code 2.
    let mut out3 = Vec::new();
    let mut err3 = Vec::new();
    let unknown_argv = vec![
        "host-service".to_string(),
        "health".to_string(),
        "--bogus-flag".to_string(),
    ];
    assert_eq!(
        host_service_cli::run(&unknown_argv, &mut out3, &mut err3),
        std::process::ExitCode::from(2)
    );
    let mut out4 = Vec::new();
    let mut err4 = Vec::new();
    let missing_val_argv = vec![
        "host-service".to_string(),
        "status".to_string(),
        "--project".to_string(),
        "--data-dir".to_string(),
        "/tmp".to_string(),
    ];
    assert_eq!(
        host_service_cli::run(&missing_val_argv, &mut out4, &mut err4),
        std::process::ExitCode::from(2)
    );

    // Client rejects a response whose server_pid disagrees with authenticated peer PID.
    let mismatch_resp = WireResponse::Health {
        protocol_version: PROTOCOL_VERSION,
        server_pid: 999_999,
        boot_identity: "boot-1".into(),
    };
    let pid_err = verify_response_peer_pid(12345, &mismatch_resp).unwrap_err();
    assert_eq!(pid_err.code, ErrorCode::Forbidden);
    assert_eq!(
        pid_err.details.get("reason"),
        Some(&JsonValue::String("host_service_peer_pid_mismatch".into()))
    );

    // Serve refuses a non-existent project with NotFound before acquiring any claim.
    let h = harness::Prod::new();
    let missing_proj = serve(
        h.state_inputs(),
        h.execution_inputs(),
        &h.handles(),
        ServeOptions {
            project_id: "project_does_not_exist_00000000000000".into(),
            idle_timeout: Some(Duration::from_secs(1)),
            ready_file: None,
            shutdown: Arc::new(AtomicBool::new(false)),
            parent_binding: None,
            resume_stop_intent: false,
        },
    )
    .unwrap_err();
    assert_eq!(missing_proj.code, ErrorCode::NotFound);
    assert_eq!(
        missing_proj.details.get("reason"),
        Some(&JsonValue::String("host_service_project_not_found".into()))
    );
}

#[test]
fn part1_p1_2_supervise_child_acquires_real_claim_and_refuses_concurrent_supervisor() {
    let h = harness::Prod::new();
    h.seed_session_host(PROJECT, LEADER, WORKER);
    let state = h.state_inputs();
    let execution = h.execution_inputs();
    let handles = h.handles();
    let (sup, _) = build_supervisor(state, execution, &handles);
    let scope = PlatformScope {
        project_id: Some(PROJECT.into()),
        ..execution.platform_scope.clone()
    };
    let resource = format!("host-service-supervisor:{PROJECT}");
    let acquired = sup
        .acquire_claim(&LifecycleClaimAcquireRequest {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: "req-sup-holder".into(),
            scope: scope.clone(),
            reason_code: "test_hold".into(),
            operation_id: "op-sup-holder".into(),
            requester_identity: "holder-1".into(),
            deadline: PlatformDeadline {
                operation_id: "op-sup-holder".into(),
                phase: "acquire".into(),
                remaining_ms: 5_000,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Verified,
            },
            data_dir_identity: scope.data_dir_identity.clone(),
            owner_identity: "holder-1".into(),
            owner_epoch: 1,
            expected_fencing_revision: 0,
            resource_identity: resource,
        })
        .expect("acquire supervisor claim");
    assert!(acquired.claim.is_some());

    // A second concurrent supervise_child MUST fail closed with Conflict before spawning any child.
    let policy = default_relaunch_policy();
    let err = supervise_child(
        state,
        execution,
        &handles,
        SuperviseOptions {
            exe: std::path::Path::new("/bin/false"),
            project_id: PROJECT,
            policy: &policy,
            idle_ms: Some(1_000),
            ready_file: None,
        },
    )
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::Conflict);
    assert_eq!(
        err.details.get("reason"),
        Some(&JsonValue::String(
            "host_service_supervisor_already_running".into()
        ))
    );
}

#[test]
fn part1_p1_1_stop_quiesce_failure_retains_server_tree_and_allows_retry() {
    use wefton_contracts::platform_tree_records::{
        AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism,
    };
    let h = harness::Prod::new();
    h.seed_session_host(PROJECT, LEADER, WORKER);
    let data_dir = h.state_inputs().data_dir.clone();
    let ready_file = data_dir.join("host-service-p1-1.ready");

    // Seed a dummy non-existent PID tree with an unconfirmed/bad start identity?
    // Even cleaner: seed a tree whose root_pid is our own process's parent (alive, not owned by NativeTreeSupervisor,
    // so check_fresh_identity returns Unconfirmed -> tree_close returns CleanupUnconfirmed -> quiesce FAILS!).
    let state = h.state_inputs();
    let execution = h.execution_inputs();
    let handles = h.handles();
    let mut scope = execution.platform_scope.clone();
    scope.project_id = Some(PROJECT.into());
    let blocker_claim = handles
        .acquire_claim(&LifecycleClaimAcquireRequest {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: "req-blocker".into(),
            scope: scope.clone(),
            reason_code: "blocker".into(),
            operation_id: "op-blocker".into(),
            requester_identity: "blocker".into(),
            deadline: PlatformDeadline {
                operation_id: "op-blocker".into(),
                phase: "acquire".into(),
                remaining_ms: 5_000,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Verified,
            },
            data_dir_identity: scope.data_dir_identity.clone(),
            owner_identity: "blocker".into(),
            owner_epoch: 1,
            expected_fencing_revision: 0,
            resource_identity: format!("blocker:{PROJECT}"),
        })
        .unwrap()
        .claim
        .unwrap();
    let blocker_tree = ProcessTreeIdentity {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req-blocker-tree".into(),
        scope: scope.clone(),
        reason_code: "blocker".into(),
        tree_id: format!("blocker:{PROJECT}"),
        work_identity_ref: "work-blocker".into(),
        owner_epoch: 1,
        boot_identity: execution.clock.boot_identity().unwrap(),
        root_pid: std::process::id(),
        root_start_identity: "unverifiable-identity".into(),
        supervision_ref: "pg-blocker".into(),
        supervision_mechanism: SupervisionMechanism::ProcessGroup,
        assignment_status: AssignmentStatus::NotApplicable,
        mechanism_evidence_ref: "ev-blocker".into(),
        lifecycle_claim_ref: blocker_claim.claim_ref.clone(),
        backend_invocation_id: "inv-blocker".into(),
        launch_version_ref: "v1".into(),
        created_at: std::time::SystemTime::now(),
        last_verified_at: std::time::SystemTime::now(),
    };
    handles.register_tree(&blocker_tree).unwrap();

    let shutdown = Arc::new(AtomicBool::new(false));
    let serve_res = std::thread::scope(|sc| {
        let handles_clone = handles.clone();
        let ready_clone = ready_file.clone();
        let shutdown_clone = shutdown.clone();
        let server_thread = sc.spawn(move || {
            serve(
                state,
                execution,
                &handles_clone,
                ServeOptions {
                    project_id: PROJECT.into(),
                    idle_timeout: Some(Duration::from_secs(10)),
                    ready_file: Some(ready_clone),
                    shutdown: shutdown_clone,
                    parent_binding: None,
                    resume_stop_intent: false,
                },
            )
        });

        let _pid = wait_for_ready(&ready_file);
        let client = HostServiceClient::new(&data_dir);

        // 1st Stop fails quiesce because blocker_tree cannot be confirmed closed!
        match client.stop(PROJECT).expect("stop error wire response") {
            WireResponse::Error { reason, .. } => {
                assert_eq!(reason, "lifecycle_quiesce_cleanup_unconfirmed");
            }
            other => panic!("expected quiesce cleanup unconfirmed error, got {other:?}"),
        }

        // Server MUST still be running AND its own host-service tree MUST STILL BE REGISTERED!
        match client.trees(PROJECT).expect("trees after failed stop") {
            WireResponse::Trees { trees, .. } => {
                assert!(
                    trees
                        .iter()
                        .any(|t| t.tree_id == format!("host-service:{PROJECT}")),
                    "server's own tree must stay registered when Stop quiesce fails (trees={trees:?})"
                );
            }
            other => panic!("unexpected trees response: {other:?}"),
        }

        // Remove blocker tree, then retry Stop -> now succeeds and exits cleanly!
        assert!(handles.deregister_tree(&blocker_tree).unwrap());
        match client.stop(PROJECT).expect("retry stop ok") {
            WireResponse::Stopped { project_id, .. } => {
                assert_eq!(project_id, PROJECT);
            }
            other => panic!("expected Stopped on retry, got {other:?}"),
        }

        server_thread.join().expect("server thread joined")
    });
    serve_res.expect("serve exited cleanly after retry");
}

fn stopsafe_wait_until(label: &str, mut ready: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !ready() {
        assert!(Instant::now() < end, "{label}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn stopsafe_queued_flush_keeps_host_alive_and_drains_on_stop() {
    use wefton_state_ports::host_work::WorkKind;
    use wefton_state_ports::store::{AuditObligation, AuditedChange, InsertRecord};

    let h = harness::Prod::new();
    h.seed_session_host(PROJECT, LEADER, WORKER);
    let locks = h.data_dir().join("projects").join(PROJECT).join("locks");
    fs::set_permissions(locks, fs::Permissions::from_mode(0o2700)).unwrap();
    let leader = h.run_cli(&[
        "leader",
        "acquire",
        "--project",
        PROJECT,
        "--agent",
        LEADER,
        "--actor",
        "human:operator",
    ]);
    assert!(leader.status.success(), "{}", leader.stderr_str());
    let state = h.state_inputs();
    let execution = h.execution_inputs();
    let store = state.state.project_store(PROJECT).unwrap();
    let ready = state.data_dir.join("ready");
    let client = HostServiceClient::new(&state.data_dir);
    let shutdown = Arc::new(AtomicBool::new(false));
    let handles = h.handles();
    let obligation = |key: &str| AuditObligation {
        key: key.into(),
        after_seq: 0,
        event: wefton_state_ports::audit::sanitize_audit_event(
            "human",
            "test",
            &JsonValue::Null,
            &JsonValue::Null,
            &JsonValue::Object([("outboxKey".into(), JsonValue::String(key.into()))].into()),
            &wefton_foundation::redact::held_value_registry(),
        )
        .unwrap(),
    };
    let key = "audit.obligation/73746f70736166652d666c757368";
    let changes = [AuditedChange::Insert {
        collection: "stopsafe-proof".into(),
        record: InsertRecord {
            id: "record".into(),
            fields: Default::default(),
        },
    }];
    let obligations = [obligation(key)];
    std::thread::scope(|threads| {
        let barrier = state
            .state
            .store()
            .acquire_file_lock(
                std::path::Path::new("locks/audit-obligations.lock"),
                &wefton_state_ports::store::default_lock_options(),
            )
            .unwrap();
        let writer = threads.spawn(|| store.commit_audited_at_head(&changes, &obligations));
        stopsafe_wait_until("the audited write did not queue for flush", || {
            let drain = store.close_host_work_admission(false).unwrap().unwrap();
            drain
                .pending()
                .unwrap()
                .iter()
                .any(|work| work.kind == WorkKind::Flush && work.id == key)
        });
        let server = threads.spawn(|| {
            serve(
                state,
                execution,
                &handles,
                ServeOptions {
                    project_id: PROJECT.into(),
                    idle_timeout: Some(Duration::from_millis(70)),
                    ready_file: Some(ready.clone()),
                    shutdown: shutdown.clone(),
                    parent_binding: None,
                    resume_stop_intent: false,
                },
            )
        });
        wait_for_ready(&ready);
        std::thread::sleep(Duration::from_millis(180));
        client
            .health()
            .expect("queued flush must prevent idle exit");

        let turn = store
            .begin_host_work(WorkKind::Turn, "waited-turn")
            .unwrap()
            .unwrap();
        let stopping = threads.spawn(|| client.stop(PROJECT));
        stopsafe_wait_until(
            "stop did not close admission while a flush was queued",
            || {
                store
                    .begin_host_work(WorkKind::Turn, "late-turn")
                    .err()
                    .is_some_and(|error| {
                        error.details.get("reason")
                            == Some(&JsonValue::String("host_work_admission_closed".into()))
                    })
            },
        );
        assert!(
            !stopping.is_finished(),
            "stop returned before the queued write"
        );
        barrier.release().unwrap();
        writer.join().unwrap().unwrap();
        let resume = h.run_cli(&[
            "agent",
            "resume",
            WORKER,
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
        ]);
        assert!(!resume.status.success());
        assert!(
            format!("{}{}", resume.stdout_str(), resume.stderr_str())
                .contains("The host is stopping and cannot accept new work"),
            "{} {}",
            resume.stdout_str(),
            resume.stderr_str(),
        );
        // Model the turn the host is waiting for and let it hand off to
        // a writer on a thread without an existing slot and to a CLI process.
        let new = [AuditedChange::Insert {
            collection: "stopsafe-proof".into(),
            record: InsertRecord {
                id: "thread-record".into(),
                fields: Default::default(),
            },
        }];
        let thread_key = "audit.obligation/73746f70736166652d746872656164";
        let thread_obligations = [obligation(thread_key)];
        let writer_after_stop = threads.spawn(move || {
            let receipt = store.commit_audited_at_head(&new, &thread_obligations)?;
            let _settlement = store
                .begin_host_work(WorkKind::Settlement, "waited-turn")?
                .unwrap();
            Ok::<_, wefton_foundation::core_error::WeftonError>(receipt)
        });
        let message = h.run_cli(&[
            "message",
            "send",
            WORKER,
            "stopsafe write from another process",
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
            "--wait",
            "0",
            "--json",
        ]);
        assert!(
            message.status.success(),
            "{} {}",
            message.stdout_str(),
            message.stderr_str()
        );
        let result: serde_json::Value = serde_json::from_slice(&message.stdout).unwrap();
        assert!(
            store
                .get("messages", result["messageId"].as_str().unwrap())
                .unwrap()
                .is_some()
        );
        writer_after_stop.join().unwrap().unwrap();
        drop(turn);
        assert!(matches!(
            stopping.join().unwrap().unwrap(),
            WireResponse::Stopped { .. }
        ));
        server.join().unwrap().unwrap();
    });
    assert!(store.get("stopsafe-proof", "record").unwrap().is_some());
    assert!(
        store
            .get("stopsafe-proof", "thread-record")
            .unwrap()
            .is_some()
    );

    // A duplicate is an actual audited-write failure. Its slot must be
    // reusable immediately, along with all of the successful writer's slots.
    assert!(
        store
            .commit_audited_at_head(&changes, &obligations)
            .is_err()
    );
    let drain = store
        .close_host_work_admission(true)
        .unwrap()
        .expect("quiet register");
    assert!(drain.pending().unwrap().is_empty());
}

#[test]
fn stopsafe_suspend_deadline_reports_the_held_work_and_quiet_returns_immediately() {
    use wefton_contracts::platform_recovery_records::{LifecycleEvent, LifecycleEventKind};
    use wefton_state_ports::host_work::WorkKind;

    let h = harness::Prod::new();
    h.seed_session_host(PROJECT, LEADER, WORKER);
    let state = h.state_inputs();
    let execution = h.execution_inputs();
    let handles = h.handles();
    let scope = PlatformScope {
        project_id: Some(PROJECT.into()),
        ..execution.platform_scope.clone()
    };
    let notice = LifecycleEvent {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "suspend-proof".into(),
        scope,
        reason_code: "suspend_notice".into(),
        event_id: "suspend-proof".into(),
        event_sequence: 1,
        boot_identity: execution.clock.boot_identity().unwrap(),
        login_session_identity: execution.platform_scope.user_identity.clone(),
        event: LifecycleEventKind::SuspendNotice,
        observed_at: execution.clock.now(),
        notice_deadline: Some(PlatformDeadline {
            operation_id: "suspend-proof".into(),
            phase: "notice".into(),
            remaining_ms: 100,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Verified,
        }),
        clock_evidence: ClockEvidence::Verified,
        stop_intent_revision: 0,
        relaunch_attempt_ledger_ref: None,
    };
    let store = state.state.project_store(PROJECT).unwrap();
    let work = store
        .begin_host_work(WorkKind::Turn, "held-turn")
        .unwrap()
        .unwrap();
    let started = Instant::now();
    let error = handles.quiesce(&notice).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("lifecycle_open_work_pending".into()))
    );
    assert_eq!(
        error.message,
        "Shutdown deadline reached with work still open (turn held-turn) / 已達關機期限，仍有工作未完成（回合 held-turn）"
    );
    assert!(started.elapsed() >= Duration::from_millis(90));
    assert!(started.elapsed() < Duration::from_secs(2));
    drop(work);

    let quiet = LifecycleEvent {
        notice_deadline: None,
        ..notice
    };
    let started = Instant::now();
    handles.quiesce(&quiet).unwrap();
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[test]
fn stopsafe_stop_timeout_answers_and_keeps_work_for_recovery() {
    use wefton_state_ports::host_work::WorkKind;

    let h = harness::Prod::new();
    h.seed_session_host(PROJECT, LEADER, WORKER);
    let state = h.state_inputs();
    // Virtual waits: the stop drain polls its whole 30 s budget
    // back-to-back instead of waiting it out (see NoSleepClock).
    let waits = std::sync::Arc::new(harness::ext::NoSleepClock::new(
        h.execution_inputs().clock.clone(),
    ));
    let mut execution = h.execution_inputs().clone();
    execution.clock = waits.clone();
    let handles = h.handles();
    let store = state.state.project_store(PROJECT).unwrap();
    let client = HostServiceClient::new(&state.data_dir);
    let run_server = |name: &str, resume_stop_intent| {
        let ready = state.data_dir.join(name);
        let shutdown = Arc::new(AtomicBool::new(false));
        std::thread::scope(|threads| {
            let server = threads.spawn(|| {
                serve(
                    state,
                    &execution,
                    &handles,
                    ServeOptions {
                        project_id: PROJECT.into(),
                        idle_timeout: Some(Duration::from_secs(2)),
                        ready_file: Some(ready.clone()),
                        shutdown: shutdown.clone(),
                        parent_binding: None,
                        resume_stop_intent,
                    },
                )
            });
            wait_for_ready(&ready);
            let started = Instant::now();
            let reply = client.stop(PROJECT);
            let elapsed = started.elapsed();
            let deadline = Instant::now() + Duration::from_secs(2);
            while !server.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            let exited = server.is_finished();
            shutdown.store(true, std::sync::atomic::Ordering::SeqCst);
            server.join().unwrap().unwrap();
            assert!(exited, "the host kept serving after the stop response");
            (reply.unwrap(), elapsed)
        })
    };

    let guard = store
        .begin_host_work(WorkKind::Flush, "last-write")
        .unwrap()
        .unwrap();
    waits.reset_slept_ms();
    let (reply, elapsed) = run_server("first-ready", false);
    let WireResponse::Error {
        reason, message, ..
    } = reply
    else {
        panic!("expected pending work at stop deadline, got {reply:?}");
    };
    assert_eq!(reason, "lifecycle_open_work_pending");
    assert!(message.contains("flush last-write"));
    let slept = waits.slept_ms();
    assert!(
        (29_000..35_000).contains(&slept),
        "stop must poll about the full 30 s drain budget, slept {slept} ms virtually"
    );
    assert!(
        elapsed < Duration::from_secs(20),
        "virtual waits answer fast, took {elapsed:?}"
    );
    let drain = store.close_host_work_admission(false).unwrap().unwrap();
    assert_eq!(drain.pending().unwrap()[0].id, "last-write");
    drop(drain);
    drop(guard);
    let (reply, elapsed) = run_server("resumed-ready", true);
    assert!(matches!(reply, WireResponse::Stopped { .. }));
    assert!(elapsed < Duration::from_secs(1));
}

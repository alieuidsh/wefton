use std::time::Duration;
use wefton_process::tree_supervision::{cancel_cleanup_response_bound, standalone_liveness_bound};

#[test]
fn published_liveness_and_cancel_bounds() {
    assert_eq!(standalone_liveness_bound(), Duration::from_millis(20_000));
    assert_eq!(
        cancel_cleanup_response_bound(),
        Duration::from_millis(5_000)
    );
}

#[cfg(target_os = "linux")]
mod linux {
    use std::io::{Read, Write};
    use std::time::{Duration, Instant};
    use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
    use wefton_contracts::platform_tree_records::{
        AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism,
    };
    use wefton_execution_ports::process::{ProcessPort, ProcessSpawnRequest};
    use wefton_process::{process_group, tree_supervision};

    fn deadline(ms: u64) -> PlatformDeadline {
        PlatformDeadline {
            operation_id: "test".into(),
            phase: "test".into(),
            remaining_ms: ms,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        }
    }

    fn request(script: &str) -> ProcessSpawnRequest {
        ProcessSpawnRequest {
            controls: wefton_execution_ports::process::SpawnControls::none(),
            command: "/bin/sh".into(),
            argv: vec!["-c".into(), script.into()],
            cwd: std::env::temp_dir(),
            environment: Default::default(),
            deadline: deadline(5_000),
        }
    }

    pub(super) struct Guard(pub(super) ProcessTreeIdentity);
    impl Drop for Guard {
        fn drop(&mut self) {
            use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};
            if self.0.root_pid > 1
                && let Some(pid) = i32::try_from(self.0.root_pid).ok().and_then(Pid::from_raw)
            {
                let options = WaitIdOptions::EXITED | WaitIdOptions::NOHANG;
                let _ = kill_process_group(pid, Signal::KILL);
                let end = Instant::now() + Duration::from_secs(60);
                loop {
                    match waitid(WaitId::Pid(pid), options) {
                        Ok(Some(_)) | Err(rustix::io::Errno::CHILD) => break,
                        _ => {}
                    }
                    assert!(
                        Instant::now() < end,
                        "timed out waiting for group root cleanup"
                    );
                    std::thread::yield_now();
                }
            }
        }
    }

    fn child_exit(tree: &ProcessTreeIdentity) -> wefton_execution_ports::process::ChildExit {
        let supervisor = tree_supervision::native_tree_supervisor(false);
        match supervisor.wait_exit(tree, &deadline(5_000)) {
            Ok(Some(exit)) => exit,
            Ok(None) => panic!("timed out waiting for child exit"),
            Err(error) => panic!("wait failed: {error:?}"),
        }
    }

    #[test]
    fn owned_group_identity_and_real_pipes() {
        let supervisor = tree_supervision::native_tree_supervisor(false);
        let mut child = supervisor
            .spawn(&request(
                "read -r value; printf 'reply:%s' \"$value\"; printf 'error' >&2",
            ))
            .unwrap();
        let guard = Guard(child.tree.clone());
        let tree = &child.tree;
        let stat = std::fs::read_to_string(format!("/proc/{}/stat", tree.root_pid)).unwrap();
        let fields: Vec<_> = stat
            .rsplit_once(')')
            .unwrap()
            .1
            .split_whitespace()
            .collect();
        assert_eq!(fields[2].parse::<u32>().unwrap(), tree.root_pid);
        assert_eq!(fields[19], tree.root_start_identity);
        assert!(
            process_group::live_descendants(tree)
                .unwrap()
                .contains(&tree.root_pid)
        );
        assert_eq!(
            tree.interface_revision,
            wefton_contracts::platform_records::interface_revision()
        );
        assert_eq!(
            tree.schema_version,
            wefton_contracts::platform_records::schema_version()
        );
        let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap();
        assert_eq!(tree.boot_identity, boot.trim());
        assert!(
            tree.request_id
                .starts_with(&format!("spawn:{}:", tree.boot_identity))
        );
        assert_eq!(tree.scope.os, "linux");
        assert_eq!(
            tree.scope.user_identity,
            rustix::process::geteuid().as_raw().to_string()
        );
        assert_eq!(tree.scope.data_dir_identity, "");
        assert_eq!(tree.scope.project_id, None);
        assert_eq!(tree.reason_code, "spawn");
        assert_eq!(
            tree.tree_id,
            format!(
                "process-group:{}:{}:{}",
                tree.boot_identity, tree.root_pid, fields[19]
            )
        );
        assert_eq!(tree.supervision_ref, tree.tree_id);
        assert_eq!(tree.mechanism_evidence_ref, tree.tree_id);
        assert_eq!(
            tree.supervision_mechanism,
            SupervisionMechanism::ProcessGroup
        );
        assert_eq!(tree.assignment_status, AssignmentStatus::NotApplicable);
        assert_eq!(tree.work_identity_ref, "");
        assert_eq!(tree.owner_epoch, 0);
        assert_eq!(tree.lifecycle_claim_ref, "");
        assert_eq!(tree.backend_invocation_id, "");
        assert_eq!(tree.launch_version_ref, "");
        assert_eq!(tree.last_verified_at, tree.created_at);
        child.stdin.write_all(b"hello\n").unwrap();
        child.stdin.flush().unwrap();
        let exit = child_exit(tree);
        assert_eq!((exit.exit_code, exit.signal), (Some(0), None));
        let mut stdout = String::new();
        let mut stderr = String::new();
        child.stdout.read_to_string(&mut stdout).unwrap();
        child.stderr.read_to_string(&mut stderr).unwrap();
        assert!(stdout == "reply:hello");
        assert!(stderr == "error");
        drop(guard);
    }

    #[test]
    fn exit_code_and_signal_are_distinct() {
        let supervisor = tree_supervision::native_tree_supervisor(false);
        for (script, code, signal) in [
            ("exit 17", Some(17), None),
            ("kill -TERM $$", None, Some("SIGTERM")),
        ] {
            let child = supervisor.spawn(&request(script)).unwrap();
            let _guard = Guard(child.tree.clone());
            let exit = child_exit(&child.tree);
            assert_eq!(exit.exit_code, code);
            assert_eq!(exit.signal.as_deref(), signal);
        }
    }

    #[test]
    fn expired_wait_keeps_group_owned() {
        let supervisor = tree_supervision::native_tree_supervisor(false);
        let child = supervisor.spawn(&request("read -r value")).unwrap();
        let _guard = Guard(child.tree.clone());
        match supervisor.wait_exit(&child.tree, &deadline(0)) {
            Ok(None) => {}
            Ok(Some(_)) => panic!("waiting child reported exited"),
            Err(error) => {
                assert_eq!(
                    error.code,
                    wefton_foundation::core_error::ErrorCode::IoError
                );
                assert_eq!(error.message, "root wait failed");
                assert_eq!(error.details.len(), 1);
                assert_eq!(
                    error.details.get("reason"),
                    Some(&wefton_foundation::core_error::JsonValue::String(
                        "root_wait_unavailable".into(),
                    )),
                );
            }
        }
        assert!(
            process_group::live_descendants(&child.tree)
                .unwrap()
                .contains(&child.tree.root_pid)
        );
    }

    #[test]
    fn detached_child_is_owned_and_waitable() {
        let supervisor = tree_supervision::native_tree_supervisor(false);
        let tree = supervisor
            .spawn_detached(&request("exec /bin/sleep 30"))
            .unwrap();
        let _guard = Guard(tree.clone());
        match supervisor.wait_exit(&tree, &deadline(0)) {
            Ok(None) => {}
            Ok(Some(_)) => panic!("detached child reported exited"),
            Err(error) => {
                assert_eq!(
                    error.code,
                    wefton_foundation::core_error::ErrorCode::IoError
                );
                assert_eq!(error.message, "root wait failed");
                assert_eq!(error.details.len(), 1);
                assert_eq!(
                    error.details.get("reason"),
                    Some(&wefton_foundation::core_error::JsonValue::String(
                        "root_wait_unavailable".into(),
                    )),
                );
            }
        }
        assert!(
            process_group::live_descendants(&tree)
                .unwrap()
                .contains(&tree.root_pid)
        );
    }

    #[test]
    fn missing_executable_has_exact_error() {
        let supervisor = tree_supervision::native_tree_supervisor(false);
        let mut request = request("");
        request.command = std::env::temp_dir()
            .join("wefton-missing-executable-c5-ea-tree")
            .to_string_lossy()
            .into_owned();
        match supervisor.spawn(&request) {
            Err(error) => {
                assert_eq!(
                    error.code,
                    wefton_foundation::core_error::ErrorCode::IoError
                );
                assert_eq!(error.message, "process spawn failed");
                assert_eq!(error.details, Default::default());
            }
            Ok(child) => {
                let _guard = Guard(child.tree);
                panic!("missing executable unexpectedly spawned");
            }
        }
    }
    #[test]
    fn registered_descriptor_is_inherited() {
        use std::os::fd::{AsRawFd, OwnedFd};
        use std::os::unix::net::UnixStream;
        use wefton_execution_ports::process::{ControlFdPurpose, InheritedFd};
        let (mut reader, writer) = UnixStream::pair().unwrap();
        let (unlisted, _other) = UnixStream::pair().unwrap();
        let unlisted_number = unlisted.as_raw_fd();
        let owned: OwnedFd = writer.into();
        let id = process_group::controls::register(owned).unwrap();
        let target = process_group::controls::fd_number(&id).unwrap();
        let script = format!(
            "import os, time; assert not os.path.exists('/proc/self/fd/{unlisted_number}'); os.write({target}, b'ok'); time.sleep(0.2)"
        );
        let mut req = request("");
        req.command = "/usr/bin/python3".into();
        req.argv = vec!["-c".into(), script];
        req.controls.inherited_fds.push(InheritedFd {
            target,
            source: id.clone(),
            purpose: ControlFdPurpose::BwrapInfo,
        });
        let supervisor = tree_supervision::native_tree_supervisor(false);
        let child = supervisor.spawn(&req).unwrap();
        let guard = Guard(child.tree.clone());
        let mut output = [0; 2];
        reader.read_exact(&mut output).unwrap();
        assert_eq!(&output, b"ok");
        assert_eq!(child_exit(&guard.0).exit_code, Some(0));
        process_group::controls::unregister(&id);
    }

    #[test]
    fn invalid_controls_refuse_before_child_exec() {
        use wefton_execution_ports::process::{ControlFdPurpose, ControlFdRef, InheritedFd};
        let marker =
            std::env::temp_dir().join(format!("wefton-controls-invalid-{}", std::process::id()));
        let _ = std::fs::remove_file(&marker);
        let mut req = request(&format!("touch '{}'", marker.display()));
        req.controls.inherited_fds.push(InheritedFd {
            target: 3,
            source: ControlFdRef(u64::MAX),
            purpose: ControlFdPurpose::BwrapInfo,
        });
        let supervisor = tree_supervision::native_tree_supervisor(false);
        assert!(supervisor.spawn(&req).is_err());
        assert!(!marker.exists());
    }

    #[test]
    #[ignore = "requires a writable delegated cgroup v2 subtree"]
    fn delegated_cgroup_placement_requires_host_configuration() {
        let path = std::path::PathBuf::from(
            std::env::var_os("WEFTON_TEST_CGROUP").expect("set WEFTON_TEST_CGROUP"),
        );
        let mut req = request("sleep 5");
        req.controls.cgroup =
            Some(wefton_execution_ports::process::CgroupPlacement { path: path.clone() });
        let supervisor = tree_supervision::native_tree_supervisor(false);
        let child = supervisor.spawn(&req).unwrap();
        let _guard = Guard(child.tree.clone());
        let membership =
            std::fs::read_to_string(format!("/proc/{}/cgroup", child.tree.root_pid)).unwrap();
        let expected = path.strip_prefix("/sys/fs/cgroup").unwrap();
        assert!(
            membership
                .lines()
                .any(|line| line.strip_prefix("0::") == expected.to_str())
        );
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
#[test]
fn unsupported_platform_refuses_spawn() {
    use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
    use wefton_execution_ports::process::{ProcessPort, ProcessSpawnRequest};
    let request = ProcessSpawnRequest {
        controls: wefton_execution_ports::process::SpawnControls::none(),
        command: "unused".into(),
        argv: Vec::new(),
        cwd: std::env::temp_dir(),
        environment: Default::default(),
        deadline: PlatformDeadline {
            operation_id: "test".into(),
            phase: "spawn".into(),
            remaining_ms: 1000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
    };
    match wefton_process::tree_supervision::native_tree_supervisor(false).spawn(&request) {
        Err(error) => {
            assert_eq!(
                error.code,
                wefton_foundation::core_error::ErrorCode::Unsupported
            );
            assert_eq!(error.message, "process group unavailable");
            assert_eq!(error.details, Default::default());
        }
        Ok(_) => panic!("unsupported platform unexpectedly spawned"),
    }
}

#[cfg(windows)]
#[test]
fn windows_spawn_reports_missing_executable() {
    use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
    use wefton_execution_ports::process::{ProcessPort, ProcessSpawnRequest, SpawnControls};
    use wefton_foundation::core_error::{ErrorCode, JsonValue};

    let command = std::env::current_exe()
        .unwrap()
        .with_file_name("wefton-ea-tree-missing.exe");
    assert!(!command.try_exists().unwrap());
    let request = ProcessSpawnRequest {
        controls: SpawnControls::none(),
        command: command.into_os_string().into_string().unwrap(),
        argv: Vec::new(),
        cwd: std::env::temp_dir(),
        environment: Default::default(),
        deadline: PlatformDeadline {
            operation_id: "test".into(),
            phase: "spawn".into(),
            remaining_ms: 5_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
    };
    match wefton_process::tree_supervision::native_tree_supervisor(false).spawn(&request) {
        Err(error) => {
            assert_eq!(error.code, ErrorCode::IoError);
            assert_eq!(error.message, "windows child spawn failed");
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String("spawn_failed".into()))
            );
            assert!(matches!(
                error.details.get("win32"),
                Some(JsonValue::Number(_))
            ));
        }
        Ok(_) => panic!("missing Windows executable unexpectedly spawned"),
    }
}

#[cfg(target_os = "linux")]
#[test]
fn expired_spawn_deadline_refuses_before_launch() {
    use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
    use wefton_execution_ports::process::{ProcessPort, ProcessSpawnRequest};
    use wefton_foundation::core_error::{ErrorCode, JsonValue};

    let mut request = ProcessSpawnRequest {
        controls: wefton_execution_ports::process::SpawnControls::none(),
        command: "/bin/sleep".into(),
        argv: vec!["30".into()],
        cwd: std::env::temp_dir(),
        environment: Default::default(),
        deadline: PlatformDeadline {
            operation_id: "test".into(),
            phase: "spawn".into(),
            remaining_ms: 0,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
    };
    for (remaining, absolute, evidence) in [
        (0, None, ClockEvidence::Unconfirmed),
        (1000, Some(std::time::UNIX_EPOCH), ClockEvidence::Verified),
    ] {
        request.deadline.remaining_ms = remaining;
        request.deadline.absolute_not_after_utc = absolute;
        request.deadline.clock_evidence = evidence;
        match wefton_process::tree_supervision::native_tree_supervisor(false).spawn(&request) {
            Err(error) => {
                assert_eq!(error.code, ErrorCode::IoError);
                assert_eq!(error.message, "process spawn deadline exceeded");
                assert_eq!(error.details.len(), 1);
                assert_eq!(
                    error.details.get("reason"),
                    Some(&JsonValue::String("deadline".into()))
                );
            }
            Ok(child) => {
                let _guard = linux::Guard(child.tree);
                panic!("expired spawn unexpectedly started");
            }
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn scoped_spawn_preserves_owner_identity_and_rejects_foreign_user() {
    use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline, PlatformScope};
    use wefton_contracts::platform_tree_records::{AssignmentStatus, WorkIdentity};
    use wefton_execution_ports::process::{
        ProcessPort, ProcessSpawnRequest, SpawnControls, SpawnOutcome,
    };
    let root = std::env::temp_dir().canonicalize().unwrap();
    let scope = PlatformScope {
        os: "linux".into(),
        user_identity: format!("uid:{}", rustix::process::geteuid().as_raw()),
        data_dir_identity: root.to_str().unwrap().into(),
        project_id: Some("project".into()),
    };
    let mut work = WorkIdentity {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "request".into(),
        scope: scope.clone(),
        reason_code: "run".into(),
        project_id: "project".into(),
        agent_id: "agent".into(),
        run_id: "run".into(),
        session_id: "session".into(),
        turn_id: None,
        attempt_id: "attempt".into(),
        request_message_ids: vec![],
        task_ids: vec![],
        runtime_id: "openai.codex".into(),
        mode: "app-server".into(),
        context_identity_ref: "context".into(),
        owner_epoch: 7,
        checkpoint_ref: None,
        stop_intent_revision: 0,
        predecessor_attempt_id: None,
    };
    let request = ProcessSpawnRequest {
        command: "/bin/true".into(),
        argv: vec![],
        cwd: root,
        environment: Default::default(),
        controls: SpawnControls::none(),
        deadline: PlatformDeadline {
            operation_id: "op".into(),
            phase: "spawn".into(),
            remaining_ms: 5000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
    };
    let owner = wefton_process::tree_supervision::native_tree_supervisor(false);
    work.scope.user_identity = "uid:foreign".into();
    assert!(matches!(
        owner.spawn_owned_scoped(&request, &work, "owner-work-ref"),
        SpawnOutcome::Refused(_)
    ));
    work.scope = scope.clone();
    let child = match owner.spawn_owned_scoped(&request, &work, "owner-work-ref") {
        SpawnOutcome::Started(child) => child,
        _ => panic!("scoped spawn failed"),
    };
    assert_eq!(child.tree.scope, scope);
    assert_eq!(child.tree.work_identity_ref, "owner-work-ref");
    assert_eq!(child.tree.owner_epoch, 7);
    assert_eq!(
        child.tree.assignment_status,
        AssignmentStatus::NotApplicable
    );
    let exit = owner
        .wait_exit(&child.tree, &request.deadline)
        .unwrap()
        .unwrap();
    assert_eq!(exit.exit_code, Some(0));

    use wefton_contracts::platform_tree_records::{
        TreeCloseMode, TreeCloseRequest, TreeCloseStatus,
    };
    let mut holding = request.clone();
    holding.command = "/bin/sh".into();
    holding.argv = vec!["-c".into(), "read -r value".into()];
    let child = match owner.spawn_owned_scoped(&holding, &work, "owner-work-ref") {
        SpawnOutcome::Started(child) => child,
        _ => panic!("scoped spawn failed"),
    };
    let _guard = linux::Guard(child.tree.clone());
    let close = TreeCloseRequest {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "close".into(),
        scope: scope.clone(),
        reason_code: "test".into(),
        tree: child.tree.clone(),
        mode: TreeCloseMode::Cancel,
        reason: "test".into(),
        deadline: request.deadline.clone(),
        cancel_ref: String::new(),
    };
    let mut foreign = close.clone();
    foreign.scope.project_id = Some("foreign".into());
    assert_eq!(
        owner.close_tree(&foreign).unwrap().status,
        TreeCloseStatus::Refused
    );
    let closed = owner.close_tree(&close).unwrap();
    assert_eq!(closed.status, TreeCloseStatus::VerifiedDead);
    assert_eq!(closed.scope, scope);
    assert_eq!(closed.tree_id, child.tree.tree_id);
}

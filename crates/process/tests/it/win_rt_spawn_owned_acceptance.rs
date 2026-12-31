//! ACCEPTANCE:

#![cfg(windows)]

use std::collections::BTreeMap;
use std::time::{Duration, Instant};
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline, PlatformScope};
use wefton_contracts::platform_tree_records::*;
use wefton_execution_ports::process::{
    ProcessPort, ProcessSpawnRequest, Reconciled, SpawnControls, SpawnOutcome, SpawnReconcileToken,
};
use wefton_process::{owner_process, tree_supervision::native_tree_supervisor};

fn deadline(ms: u64) -> PlatformDeadline {
    PlatformDeadline {
        operation_id: "windows-runtime".into(),
        phase: "test".into(),
        remaining_ms: ms,
        absolute_not_after_utc: None,
        clock_evidence: ClockEvidence::Verified,
    }
}
fn request(role: &str) -> ProcessSpawnRequest {
    ProcessSpawnRequest {
        command: std::env::current_exe()
            .unwrap()
            .to_string_lossy()
            .into_owned(),
        argv: vec![
            "--exact".into(),
            "win_rt_spawn_owned_acceptance::win_rt_external_child".into(),
            "--nocapture".into(),
        ],
        cwd: std::env::temp_dir(),
        environment: BTreeMap::from([("WIN_RT_ROLE".into(), role.into())]),
        controls: SpawnControls::none(),
        deadline: deadline(5000),
    }
}
fn close(tree: &ProcessTreeIdentity) -> TreeCloseRequest {
    TreeCloseRequest {
        interface_revision: tree.interface_revision.clone(),
        schema_version: tree.schema_version,
        request_id: "cleanup".into(),
        scope: tree.scope.clone(),
        reason_code: "test_cleanup".into(),
        tree: tree.clone(),
        mode: TreeCloseMode::Cancel,
        reason: "cleanup".into(),
        deadline: deadline(5000),
        cancel_ref: String::new(),
    }
}
fn wait_gone(pid: u32, identity: &str) {
    let end = Instant::now() + Duration::from_secs(60);
    while owner_process::start_identity(pid).as_deref() == Some(identity) {
        assert!(
            Instant::now() < end,
            "owned process {pid} survived job cleanup for 5 seconds"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn read_pid_file(path: &std::path::Path) -> (u32, String) {
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        if let Ok(text) = std::fs::read_to_string(path)
            && let Some((pid, identity)) = text.split_once('\n')
            && let Ok(pid) = pid.parse::<u32>()
            && !identity.is_empty()
        {
            return (pid, identity.to_string());
        }
        assert!(
            Instant::now() < end,
            "child must create a real sleeping grandchild"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

type RawHandle = *mut std::ffi::c_void;

#[allow(unsafe_code)]
#[link(name = "user32")]
unsafe extern "system" {
    fn GetThreadDesktop(thread: u32) -> RawHandle;
    fn GetProcessWindowStation() -> RawHandle;
    fn GetUserObjectInformationW(
        object: RawHandle,
        index: i32,
        info: *mut std::ffi::c_void,
        length: u32,
        needed: *mut u32,
    ) -> i32;
}

#[allow(unsafe_code)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentThreadId() -> u32;
    fn GetPriorityClass(process: RawHandle) -> u32;
    fn GetCurrentProcess() -> RawHandle;
    fn GetProcessInformation(process: RawHandle, class: i32, info: *mut u32, size: u32) -> i32;
}

#[allow(unsafe_code)]
fn user_object_name(desktop: RawHandle) -> String {
    unsafe {
        if desktop.is_null() {
            return String::new();
        }
        let mut needed = 0u32;
        let _ = GetUserObjectInformationW(desktop, 2, std::ptr::null_mut(), 0, &mut needed);
        if needed < 2 {
            return String::new();
        }
        let mut buffer = vec![0u16; (needed as usize).div_ceil(2)];
        if GetUserObjectInformationW(
            desktop,
            2,
            buffer.as_mut_ptr().cast::<std::ffi::c_void>(),
            needed,
            &mut needed,
        ) == 0
        {
            return String::new();
        }
        let len = buffer.iter().position(|c| *c == 0).unwrap_or(buffer.len());
        String::from_utf16_lossy(&buffer[..len])
    }
}

#[test]
#[allow(unsafe_code)]
fn win_rt_external_child() {
    match std::env::var("WIN_RT_ROLE").as_deref() {
        Ok("desktop") => {
            let text = unsafe {
                let process = GetCurrentProcess();
                let station = GetProcessWindowStation();
                let desktop = GetThreadDesktop(GetCurrentThreadId());
                let mut flags = [0u32; 3];
                let mut needed = 0;
                assert_ne!(
                    GetUserObjectInformationW(
                        station,
                        1,
                        flags.as_mut_ptr().cast(),
                        12,
                        &mut needed
                    ),
                    0
                );
                let mut memory_priority = 0;
                assert_ne!(
                    GetProcessInformation(process, 0, &mut memory_priority, 4),
                    0
                );
                format!(
                    "{}\n{}\n{}\n{}\n{memory_priority}",
                    user_object_name(station),
                    user_object_name(desktop),
                    flags[2] & 1,
                    GetPriorityClass(process)
                )
            };
            std::fs::write(std::env::var("WIN_RT_DESKTOP_FILE").unwrap(), text).unwrap();
        }
        Ok("exit") => std::process::exit(23),
        Ok("flood") => {
            std::io::Write::write_all(&mut std::io::stdout(), &vec![b'x'; 200_000]).unwrap();
            std::io::Write::write_all(&mut std::io::stderr(), &vec![b'x'; 200_000]).unwrap();
        }
        Ok("echo") => {
            let mut text = String::new();
            std::io::Read::read_to_string(&mut std::io::stdin(), &mut text).unwrap();
            println!("ECHO={text}");
        }
        Ok("grandchild" | "orphan") => {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "win_rt_spawn_owned_acceptance::win_rt_external_child",
                    "--nocapture",
                ])
                .env("WIN_RT_ROLE", "sleep")
                .spawn()
                .unwrap();
            let id = owner_process::start_identity(child.id()).unwrap();
            std::fs::write(
                std::env::var("WIN_RT_PID_FILE").unwrap(),
                format!("{}\n{id}", child.id()),
            )
            .unwrap();
            if std::env::var("WIN_RT_ROLE").as_deref() == Ok("orphan") {
                std::process::exit(0);
            }
            let _ = child.wait();
        }
        Ok("sleep") => std::thread::sleep(Duration::from_secs(60)),
        _ => {}
    }
}

#[test]
fn win_rt_owned_wait_returns_real_exit_code() {
    let port = native_tree_supervisor(false);
    let outcome = port.spawn_owned(&request("exit"));
    assert!(
        outcome.is_started(),
        "Windows owned spawn must start a real child"
    );
    let child = outcome.into_result().unwrap();
    let exit = port
        .wait_exit(&child.tree, &deadline(5000))
        .unwrap()
        .expect("real child exits");
    assert_eq!(exit.exit_code, Some(23));
    assert_eq!(exit.signal, None);
    let result = port.close_tree(&close(&child.tree)).unwrap();
    assert_eq!(result.status, TreeCloseStatus::VerifiedDead);
}

#[test]
fn win_rt_owned_drop_kills_grandchild() {
    let port = native_tree_supervisor(false);
    let path = std::env::temp_dir().join(format!("win-rt-drop-{}.pid", std::process::id()));
    let mut request = request("grandchild");
    request.environment.insert(
        "WIN_RT_PID_FILE".into(),
        path.to_string_lossy().into_owned(),
    );
    let outcome = port.spawn_owned(&request);
    assert!(
        outcome.is_started(),
        "Windows drop test must own a real child"
    );
    let child = outcome.into_result().unwrap();
    let root = child.tree.root_pid;
    let root_identity = owner_process::start_identity(root).unwrap();
    let (pid, identity) = read_pid_file(&path);
    assert_eq!(
        owner_process::start_identity(pid).as_deref(),
        Some(identity.as_str())
    );
    assert!(port.tree_members(root).unwrap().contains(&pid));
    drop(child);
    wait_gone(root, &root_identity);
    wait_gone(pid, &identity);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn win_rt_owned_cleanup_kills_grandchild() {
    let port = native_tree_supervisor(false);
    let path = std::env::temp_dir().join(format!("win-rt-close-{}.pid", std::process::id()));
    let mut request = request("grandchild");
    request.environment.insert(
        "WIN_RT_PID_FILE".into(),
        path.to_string_lossy().into_owned(),
    );
    let outcome = port.spawn_owned(&request);
    assert!(
        outcome.is_started(),
        "Windows cleanup test must own a real child"
    );
    let child = outcome.into_result().unwrap();
    let root = child.tree.root_pid;
    let root_identity = owner_process::start_identity(root).unwrap();
    let (pid, identity) = read_pid_file(&path);
    assert_eq!(
        port.close_tree(&close(&child.tree)).unwrap().status,
        TreeCloseStatus::VerifiedDead
    );
    wait_gone(root, &root_identity);
    wait_gone(pid, &identity);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn win_rt_reconcile_matches_exact_creation_time() {
    let port = native_tree_supervisor(false);
    let outcome = port.spawn_owned(&request("sleep"));
    assert!(
        outcome.is_started(),
        "Windows reconciliation test must own a live child"
    );
    let child = outcome.into_result().unwrap();
    let token = SpawnReconcileToken(child.tree.supervision_ref.clone());
    let recovered = match port.reconcile_uncertain(&token).unwrap() {
        Reconciled::Adopted(handle) => handle,
        _ => panic!("matching pid plus kernel creation time must reconcile as running"),
    };
    assert_eq!(recovered.tree, child.tree);
    let live = TreeLivenessRequest {
        interface_revision: child.tree.interface_revision.clone(),
        schema_version: child.tree.schema_version,
        request_id: "fresh".into(),
        scope: child.tree.scope.clone(),
        reason_code: "test".into(),
        tree: child.tree.clone(),
        fresh: true,
        deadline: deadline(1000),
    };
    assert_eq!(
        port.check_fresh_identity(&live).unwrap().status,
        TreeLivenessStatus::AliveMatch
    );
    let owner = owner_process::start_identity(child.tree.root_pid).unwrap();
    assert_eq!(
        port.probe_owner_process(child.tree.root_pid, &owner, &deadline(1000))
            .unwrap(),
        wefton_execution_ports::owner_process::OwnerProcessStatus::AliveMatch
    );

    drop(recovered);
    assert!(port.wait_exit(&child.tree, &deadline(0)).unwrap().is_none());
    assert_eq!(
        port.close_tree(&close(&child.tree)).unwrap().status,
        TreeCloseStatus::VerifiedDead
    );
    assert!(matches!(
        port.reconcile_uncertain(&token).unwrap(),
        Reconciled::ClosedAbsent(_)
    ));
}

#[test]
fn win_rt_reconcile_rejects_reused_pid_identity() {
    let port = native_tree_supervisor(false);
    let outcome = port.spawn_owned(&request("sleep"));
    assert!(
        outcome.is_started(),
        "Windows mismatch test must own a live child"
    );
    let child = outcome.into_result().unwrap();
    let created = child.tree.root_start_identity.parse::<u64>().unwrap();
    assert_eq!(
        port.probe_owner_process(
            child.tree.root_pid,
            &format!("windows:{}", created + 1),
            &deadline(1000)
        )
        .unwrap(),
        wefton_execution_ports::owner_process::OwnerProcessStatus::IdentityMismatch
    );
    assert_eq!(
        port.probe_owner_process(child.tree.root_pid, "unix-ms:legacy", &deadline(1000))
            .unwrap(),
        wefton_execution_ports::owner_process::OwnerProcessStatus::Unconfirmed
    );

    let token = SpawnReconcileToken(format!(
        "windows-job:{}:{}",
        child.tree.root_pid,
        created + 1
    ));
    assert!(
        matches!(
            port.reconcile_uncertain(&token).unwrap(),
            Reconciled::ClosedAbsent(_)
        ),
        "one tick creation-time mismatch must never adopt a reused pid"
    );
    assert!(matches!(
        port.reconcile_uncertain(&SpawnReconcileToken("unknown".into()))
            .unwrap(),
        Reconciled::StillPending
    ));
    assert!(port.wait_exit(&child.tree, &deadline(0)).unwrap().is_none());
    assert_eq!(
        port.close_tree(&close(&child.tree)).unwrap().status,
        TreeCloseStatus::VerifiedDead
    );
}

#[test]
fn win_rt_spawn_and_detached_are_real_job_children() {
    let port = native_tree_supervisor(false);
    let result = port.spawn(&request("sleep"));
    assert!(
        result.is_ok(),
        "Windows legacy spawn must use a real job child"
    );
    let child = result.unwrap();
    let mut invalid = close(&child.tree);
    invalid.tree.root_start_identity.push('0');
    assert_eq!(
        port.close_tree(&invalid).unwrap().status,
        TreeCloseStatus::Refused
    );
    assert!(port.wait_exit(&child.tree, &deadline(0)).unwrap().is_none());
    assert!(
        port.signal_tree(
            &wefton_execution_ports::process::SignalTarget::UnrecordedByForce {
                pid: child.tree.root_pid
            },
            true
        )
        .unwrap()
    );
    assert!(
        port.wait_exit(&child.tree, &deadline(5000))
            .unwrap()
            .is_some()
    );
    let tree = port.spawn_detached(&request("flood")).unwrap();
    assert_eq!(
        port.wait_exit(&tree, &deadline(5000))
            .unwrap()
            .unwrap()
            .exit_code,
        Some(0)
    );
    assert_eq!(
        port.close_tree(&close(&tree)).unwrap().status,
        TreeCloseStatus::VerifiedDead
    );
}

#[test]
fn win_rt_scoped_launch_preserves_authenticated_work() {
    let port = native_tree_supervisor(false);
    let scope = PlatformScope {
        os: "windows".into(),
        user_identity: "test-owner".into(),
        data_dir_identity: std::fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .to_string_lossy()
            .into_owned(),
        project_id: Some("project".into()),
    };
    let work = WorkIdentity {
        interface_revision: "test".into(),
        schema_version: 1,
        request_id: "work".into(),
        scope,
        reason_code: "test".into(),
        project_id: "project".into(),
        agent_id: "agent".into(),
        run_id: "run".into(),
        session_id: "session".into(),
        turn_id: None,
        attempt_id: "attempt".into(),
        request_message_ids: vec![],
        task_ids: vec![],
        runtime_id: "runtime".into(),
        mode: "oneshot".into(),
        context_identity_ref: String::new(),
        owner_epoch: 1,
        checkpoint_ref: None,
        stop_intent_revision: 0,
        predecessor_attempt_id: None,
    };
    let outcome = port.spawn_owned_scoped(&request("exit"), &work, "work-ref");
    assert!(
        outcome.is_started(),
        "Windows scoped spawn must start a job child"
    );
    let child = outcome.into_result().unwrap();
    assert_eq!(child.tree.scope, work.scope);
    assert_eq!(child.tree.owner_epoch, 1);
    assert_eq!(child.tree.work_identity_ref, "work-ref");
    assert_eq!(
        port.wait_exit(&child.tree, &deadline(5000))
            .unwrap()
            .unwrap()
            .exit_code,
        Some(23)
    );
    assert_eq!(
        port.close_tree(&close(&child.tree)).unwrap().status,
        TreeCloseStatus::VerifiedDead
    );
    let mut invalid = work;
    invalid.owner_epoch = 0;
    assert!(matches!(
        port.spawn_owned_scoped(&request("exit"), &invalid, "work-ref"),
        SpawnOutcome::Refused(_)
    ));
}

#[test]
fn win_rt_failed_launch_has_no_child() {
    let port = native_tree_supervisor(false);
    let mut request = request("exit");
    request.command = request
        .cwd
        .join("win-rt-nonexistent-executable.exe")
        .to_string_lossy()
        .into_owned();
    let error = match port.spawn_owned(&request) {
        SpawnOutcome::Refused(error) => error,
        _ => panic!("a missing Windows executable must refuse before a child runs"),
    };
    assert_eq!(
        error.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "spawn_failed".into()
        )),
        "refusal must come from the real Windows spawn path"
    );
    request.deadline = deadline(0);
    assert!(matches!(
        port.spawn_owned(&request),
        SpawnOutcome::Refused(_)
    ));
}

#[test]
fn win_rt_owned_stdio_delivers_eof() {
    use std::io::{Read, Write};
    let port = native_tree_supervisor(false);
    let outcome = port.spawn_owned(&request("echo"));
    assert!(
        outcome.is_started(),
        "Windows stdio spawn must start a real child"
    );
    let mut child = outcome.into_result().unwrap();
    child.stdin.write_all(b"runtime-input").unwrap();
    drop(child.stdin);
    let exit = port
        .wait_exit(&child.tree, &deadline(5000))
        .unwrap()
        .expect("stdin drop must deliver EOF");
    assert_eq!(exit.exit_code, Some(0));
    let mut output = String::new();
    child.stdout.read_to_string(&mut output).unwrap();
    assert!(output.contains("ECHO=runtime-input"));
    assert_eq!(
        port.close_tree(&close(&child.tree)).unwrap().status,
        TreeCloseStatus::VerifiedDead
    );
}

#[test]
fn win_rt_reconcile_exited_root_closes_remaining_job() {
    let port = native_tree_supervisor(false);
    let path = std::env::temp_dir().join(format!("win-rt-orphan-{}.pid", std::process::id()));
    let mut request = request("orphan");
    request.environment.insert(
        "WIN_RT_PID_FILE".into(),
        path.to_string_lossy().into_owned(),
    );
    let outcome = port.spawn_owned(&request);
    assert!(
        outcome.is_started(),
        "Windows orphan reconciliation must own a real job"
    );
    let child = outcome.into_result().unwrap();
    assert_eq!(
        port.wait_exit(&child.tree, &deadline(5000))
            .unwrap()
            .unwrap()
            .exit_code,
        Some(0)
    );
    let (pid, identity) = read_pid_file(&path);
    assert_eq!(
        owner_process::start_identity(pid).as_deref(),
        Some(identity.as_str())
    );
    assert!(matches!(
        port.reconcile_uncertain(&SpawnReconcileToken(child.tree.supervision_ref.clone()))
            .unwrap(),
        Reconciled::ClosedAbsent(_)
    ));
    wait_gone(pid, &identity);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn win_rt_owned_child_is_on_private_desktop_below_normal() {
    let port = native_tree_supervisor(false);
    let path = std::env::temp_dir().join(format!("win-rt-desktop-{}.txt", std::process::id()));
    let mut request = request("desktop");
    request.environment.insert(
        "WIN_RT_DESKTOP_FILE".into(),
        path.to_string_lossy().into_owned(),
    );
    let outcome = port.spawn_owned(&request);
    assert!(
        outcome.is_started(),
        "Windows desktop test must own a real child"
    );
    let child = outcome.into_result().unwrap();
    assert_eq!(
        port.wait_exit(&child.tree, &deadline(5000))
            .unwrap()
            .unwrap()
            .exit_code,
        Some(0)
    );
    let text = std::fs::read_to_string(&path).unwrap();
    let fields: Vec<_> = text.lines().collect();
    assert_eq!(fields.len(), 5, "{text}");
    assert!(
        fields[0].starts_with("Service-0x0-") && fields[0].ends_with('$'),
        "{text}"
    );
    assert!(fields[1].starts_with("WeftonDesk-"), "{text}");
    assert_eq!(fields[2], "0", "child station is visible");
    assert_eq!(fields[3], "16384", "child priority is not below-normal");
    assert_eq!(fields[4], "2", "child memory priority is not low");
    assert_eq!(
        port.close_tree(&close(&child.tree)).unwrap().status,
        TreeCloseStatus::VerifiedDead
    );
    std::fs::remove_file(path).unwrap();
}

#[test]
fn win_rt_owned_drop_interrupts_concurrent_wait() {
    let port = native_tree_supervisor(false);
    let outcome = port.spawn_owned(&request("sleep"));
    assert!(
        outcome.is_started(),
        "Windows concurrent wait must own a real child"
    );
    let child = outcome.into_result().unwrap();
    let tree = child.tree.clone();
    let identity = owner_process::start_identity(tree.root_pid).unwrap();
    let dropper = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        drop(child);
    });
    let result = port.wait_exit(&tree, &deadline(5000));
    dropper.join().unwrap();
    assert!(
        result.is_ok_and(|exit| exit.is_some()),
        "a waiting observer must not retain job ownership after the owned handle drops"
    );
    wait_gone(tree.root_pid, &identity);
}

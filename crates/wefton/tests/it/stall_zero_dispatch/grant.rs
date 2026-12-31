use super::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::UnixListener;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};
use wefton_feature_ports::messages::MessageService;
use wefton_foundation::core_error::JsonValue;
use wefton_process::bounded::{BoundedCleanup, BoundedSpec, BoundedStdin, run_bounded};
use wefton_state_ports::stall_zero::{DISPATCHES, decode};

struct SocketOwner(std::path::PathBuf, u64, u64);
impl Drop for SocketOwner {
    fn drop(&mut self) {
        if std::fs::symlink_metadata(&self.0)
            .is_ok_and(|m| m.file_type().is_socket() && m.dev() == self.1 && m.ino() == self.2)
        {
            let _ = std::fs::remove_file(&self.0);
        }
    }
}

#[test]
fn stall_zero_real_controller_denial_publishes_blocked_without_consume() {
    const SENDER: &str = "agent_1123456789abcdef0123456789abcdef";
    const TARGET: &str = "agent_2123456789abcdef0123456789abcdef";
    const REQUESTER: &str = "human:requester";
    let fixture = crate::harness::Prod::new_with_stall_rpc();
    fixture.seed_session_host(PROJECT, SENDER, TARGET);
    activate_stall_zero_effects(&fixture);
    let JsonValue::Object(task) = fixture
        .handles()
        .create_task(
            PROJECT,
            REQUESTER,
            "Check grant",
            &["Use the approved build lane".into()],
            &[],
            Some(TARGET),
        )
        .unwrap()
    else {
        panic!("task missing")
    };
    let JsonValue::String(task_id) = &task["id"] else {
        panic!("task ID missing")
    };
    let root = fixture.data_dir().canonicalize().unwrap();
    let protected = std::path::PathBuf::from(format!(
        "/run/user/{}/wefton-controller",
        rustix::process::geteuid().as_raw()
    ));
    match std::fs::DirBuilder::new().mode(0o700).create(&protected) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => panic!("protected controller directory unavailable: {error}"),
    }
    let directory = std::fs::symlink_metadata(&protected).unwrap();
    assert!(
        directory.is_dir()
            && directory.uid() == rustix::process::geteuid().as_raw()
            && directory.mode() & 0o077 == 0
    );
    let socket = protected.join(root.file_name().unwrap());
    let listener = UnixListener::bind(&socket).unwrap();
    let identity = std::fs::symlink_metadata(&socket).unwrap();
    let _owner = SocketOwner(socket.clone(), identity.dev(), identity.ino());
    let config = root.join("windows-build-controller.json");
    std::fs::write(
        &config,
        serde_json::json!({
            "socket": socket, "uid": rustix::process::geteuid().as_raw(),
            "seat": "fixture-seat", "build_class": "test", "authority": "fixture-controller"
        })
        .to_string(),
    )
    .unwrap();
    std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let done = Arc::new(AtomicBool::new(false));
    let peer_done = done.clone();
    let peer = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut socket = loop {
            match listener.accept() {
                Ok((socket, _)) => break socket,
                Err(error)
                    if error.kind() == std::io::ErrorKind::WouldBlock
                        && Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(5))
                }
                result => panic!("controller request missing: {result:?}"),
            }
        };
        socket
            .set_read_timeout(Some(Duration::from_secs(60)))
            .unwrap();
        let mut input = String::new();
        BufReader::new((&socket).take(4097))
            .read_line(&mut input)
            .unwrap();
        assert!(input.len() <= 4096 && input.ends_with('\n'));
        let mut frame: serde_json::Value = serde_json::from_str(&input).unwrap();
        assert_eq!(frame["op"], "request");
        assert_eq!(frame["scope"]["project"], PROJECT);
        frame["decision"] = "denied".into();
        writeln!(socket, "{frame}").unwrap();
        drop(socket);
        let until = Instant::now() + Duration::from_secs(60);
        loop {
            match listener.accept() {
                Ok(_) => return false,
                Err(error)
                    if error.kind() == std::io::ErrorKind::WouldBlock
                        && peer_done.load(Ordering::Acquire) =>
                {
                    return true;
                }
                Err(error)
                    if error.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < until =>
                {
                    std::thread::sleep(Duration::from_millis(5))
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    panic!("controller observation deadline elapsed")
                }
                Err(error) => panic!("controller listener failed: {error}"),
            }
        }
    });
    let result = run_bounded(BoundedSpec {
        program: env!("CARGO_BIN_EXE_wefton").into(),
        args: [
            "agent",
            "ask",
            "--run",
            "--project",
            PROJECT,
            "--actor",
            REQUESTER,
            "--agent",
            TARGET,
            "--from",
            SENDER,
            "--task",
            task_id,
            "--model",
            "gpt-5.6-sol",
            "--request-id",
            "grant-denied-live",
            "--require-resource",
            "windows-build",
        ]
        .map(str::to_owned)
        .into(),
        env: [
            (
                "WEFTON_DATA_DIR".into(),
                root.to_string_lossy().into_owned(),
            ),
            ("WEFTON_RUNNER_AUTO_START".into(), "0".into()),
        ]
        .into(),
        cwd: root,
        stdin: BoundedStdin::Null,
        timeout: Duration::from_secs(15),
        cleanup: Duration::from_secs(5),
        max_output: 65536,
        stdout_cap: 65536,
        stderr_cap: 65536,
        appcontainer_sid: None,
    });
    done.store(true, Ordering::Release);
    assert_eq!(result.cleanup, BoundedCleanup::VerifiedDead);
    assert!(
        !result.timed_out && result.exit_code().is_some_and(|code| code != 0),
        "{result:?}"
    );
    assert!(peer.join().unwrap(), "denied grant must never be consumed");
    let store = fixture.state_inputs().state.project_store(PROJECT).unwrap();
    let snapshot = store
        .list(DISPATCHES, &|_| true)
        .unwrap()
        .iter()
        .map(|row| decode::<wefton_contracts::stall_zero::LivenessSnapshotV1>(row).unwrap())
        .find(|row| row.dispatch.request_id == "grant-denied-live")
        .expect("dispatch missing");
    let end = DispatchLedger::new(store, PROJECT)
        .end(&snapshot.dispatch.dispatch_id)
        .unwrap()
        .expect("denial must be durable");
    assert_eq!(
        end.evidence.class,
        wefton_contracts::stall_zero::EndClass::Blocked
    );
    assert_eq!(end.evidence.reason, "windows_grant_denied");
    let need = end.evidence.need.unwrap();
    assert_eq!(need.authority, "fixture-controller");
    assert!(
        need.next_action.contains("windows_grant_next_action")
            && need.next_action.contains("authorized Windows build grant")
            && need.next_action.contains("取得授權的 Windows 建置許可")
    );
}

#[test]
fn stall_zero_run_user_sibling_controller_is_never_contacted() {
    const SENDER: &str = "agent_1123456789abcdef0123456789abcdef";
    const TARGET: &str = "agent_2123456789abcdef0123456789abcdef";
    const REQUESTER: &str = "human:requester";
    let fixture = crate::harness::Prod::new_with_stall_rpc();
    fixture.seed_session_host(PROJECT, SENDER, TARGET);
    activate_stall_zero_effects(&fixture);
    let JsonValue::Object(task) = fixture
        .handles()
        .create_task(
            PROJECT,
            REQUESTER,
            "Check grant",
            &["Use the approved build lane".into()],
            &[],
            Some(TARGET),
        )
        .unwrap()
    else {
        panic!("task missing")
    };
    let JsonValue::String(task_id) = &task["id"] else {
        panic!("task ID missing")
    };
    let root = fixture.data_dir().canonicalize().unwrap();
    let user_root =
        std::path::PathBuf::from(format!("/run/user/{}", rustix::process::geteuid().as_raw()));
    match std::fs::DirBuilder::new().mode(0o700).create(&user_root) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => panic!("runtime user directory unavailable: {error}"),
    }
    let socket = user_root.join(format!(
        "wefton-negative-{}.sock",
        root.file_name().unwrap().to_string_lossy()
    ));
    let _ = std::fs::remove_file(&socket);
    let listener = UnixListener::bind(&socket).unwrap();
    let identity = std::fs::symlink_metadata(&socket).unwrap();
    let _owner = SocketOwner(socket.clone(), identity.dev(), identity.ino());
    let config = root.join("windows-build-controller.json");
    std::fs::write(
        &config,
        serde_json::json!({
            "socket": socket, "uid": rustix::process::geteuid().as_raw(),
            "seat": "fixture-seat", "build_class": "test", "authority": "fixture-controller"
        })
        .to_string(),
    )
    .unwrap();
    std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let done = Arc::new(AtomicBool::new(false));
    let peer_done = done.clone();
    let peer = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    stream
                        .set_read_timeout(Some(Duration::from_secs(60)))
                        .unwrap();
                    let mut input = String::new();
                    BufReader::new((&stream).take(4097))
                        .read_line(&mut input)
                        .unwrap();
                    let mut frame: serde_json::Value = serde_json::from_str(&input).unwrap();
                    frame["decision"] = "denied".into();
                    writeln!(stream, "{frame}").unwrap();
                    return true;
                }
                Err(error)
                    if error.kind() == std::io::ErrorKind::WouldBlock
                        && Instant::now() < deadline =>
                {
                    if peer_done.load(Ordering::Acquire) {
                        return false;
                    }
                    std::thread::sleep(Duration::from_millis(5))
                }
                Err(error) => panic!("controller listener failed: {error}"),
            }
        }
    });
    let result = run_bounded(BoundedSpec {
        program: env!("CARGO_BIN_EXE_wefton").into(),
        args: [
            "agent",
            "ask",
            "--run",
            "--project",
            PROJECT,
            "--actor",
            REQUESTER,
            "--agent",
            TARGET,
            "--from",
            SENDER,
            "--task",
            task_id,
            "--model",
            "gpt-5.6-sol",
            "--request-id",
            "grant-negative-sibling",
            "--require-resource",
            "windows-build",
        ]
        .map(str::to_owned)
        .into(),
        env: [
            (
                "WEFTON_DATA_DIR".into(),
                root.to_string_lossy().into_owned(),
            ),
            ("WEFTON_RUNNER_AUTO_START".into(), "0".into()),
        ]
        .into(),
        cwd: root,
        stdin: BoundedStdin::Null,
        timeout: Duration::from_secs(15),
        cleanup: Duration::from_secs(5),
        max_output: 65536,
        stdout_cap: 65536,
        stderr_cap: 65536,
        appcontainer_sid: None,
    });
    done.store(true, Ordering::Release);
    assert_eq!(result.cleanup, BoundedCleanup::VerifiedDead);
    assert!(
        !result.timed_out && result.exit_code().is_some_and(|code| code != 0),
        "{result:?}"
    );
    assert!(
        !peer.join().unwrap(),
        "unprotected /run/user sibling controller must never be contacted"
    );
    let store = fixture.state_inputs().state.project_store(PROJECT).unwrap();
    let snapshot = store
        .list(DISPATCHES, &|_| true)
        .unwrap()
        .iter()
        .map(|row| decode::<wefton_contracts::stall_zero::LivenessSnapshotV1>(row).unwrap())
        .find(|row| row.dispatch.request_id == "grant-negative-sibling")
        .expect("dispatch missing");
    let end = DispatchLedger::new(store, PROJECT)
        .end(&snapshot.dispatch.dispatch_id)
        .unwrap()
        .expect("negative endpoint must be a durable blocked end");
    assert_eq!(
        end.evidence.class,
        wefton_contracts::stall_zero::EndClass::Blocked
    );
    assert_eq!(end.evidence.reason, "windows_grant_unavailable");
}

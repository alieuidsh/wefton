//! A unix socket path holds 107 bytes. The host service starts, answers and is
//! found for a data folder whose path is longer than that.
#![cfg(target_os = "linux")]

use crate::harness;
use std::fs;
use std::os::unix::fs::FileTypeExt;
use std::path::Path;
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};
use wefton::app_entry::host_service_ipc::{HostServiceClient, WireResponse, socket_path};

const PROJECT: &str = "project_5c0a7000112233445566778899aabbcc";
const LEADER: &str = "agent_5c0a7000112233445566778899aabb01";
const WORKER: &str = "agent_5c0a7000112233445566778899aabb02";

struct Service(Child);

impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn serve(data: &Path, ready: &Path) -> Service {
    let _ = fs::remove_file(ready);
    let child = crate::harness::ext::wefton_command_from(env!("CARGO_BIN_EXE_wefton"))
        .args(["host-service", "serve", "--project", PROJECT, "--data-dir"])
        .arg(data)
        .args(["--idle-ms", "10000", "--ready-file"])
        .arg(ready)
        .env_remove("META_API_KEY")
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let mut service = Service(child);
    let end = Instant::now() + Duration::from_secs(60);
    while !ready.exists() {
        assert!(
            service.0.try_wait().unwrap().is_none(),
            "the host service ended before it was ready"
        );
        assert!(Instant::now() < end, "the host service is not ready");
        std::thread::sleep(Duration::from_millis(15));
    }
    service
}

fn served_by(data: &Path) -> u32 {
    match HostServiceClient::new(data).health().expect("health") {
        WireResponse::Health { server_pid, .. } => server_pid,
        other => panic!("unexpected health: {other:?}"),
    }
}

#[test]
fn sockpath_host_service_serves_a_data_folder_with_a_long_path() {
    let top = tempfile::tempdir().unwrap();
    // Each of these letters takes three bytes.
    let deep = top.path().join("很長的資料夾名稱".repeat(5));
    fs::create_dir(&deep).unwrap();
    let h = harness::Prod::new_in(&deep);
    h.seed_session_host(PROJECT, LEADER, WORKER);
    let data = h.state_inputs().data_dir.clone();
    let socket = socket_path(&data);
    assert!(socket.as_os_str().len() > 120, "{socket:?}");
    let ready = data.join("sockpath.ready");

    let mut first = serve(&data, &ready);
    assert_eq!(served_by(&data), first.0.id());
    assert!(
        fs::symlink_metadata(&socket)
            .unwrap()
            .file_type()
            .is_socket()
    );

    // After a crash the socket stays behind and the next service takes it over.
    first.0.kill().unwrap();
    first.0.wait().unwrap();
    assert!(socket.exists());
    let mut second = serve(&data, &ready);
    assert_eq!(served_by(&data), second.0.id());
    HostServiceClient::new(&data).stop(PROJECT).unwrap();
    assert!(second.0.wait().unwrap().success());
    assert!(!socket.exists());
}

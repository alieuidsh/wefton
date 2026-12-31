#![cfg(target_os = "linux")]

#[path = "host_service_ipc_protocol.rs"]
mod protocol;
#[path = "host_service_ipc_server.rs"]
mod server;
#[path = "host_service_ipc_supervise.rs"]
mod supervise;

use std::fs::File;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use wefton_execution_ports::compose::ExecutionInputs;
use wefton_feature_ports::compose::ServiceHandles;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_lifecycle::relaunch_ledger::{self, RelaunchLedger};
use wefton_lifecycle::supervisor::{self, Supervisor};
use wefton_state_ports::compose::StateInputs;

pub use protocol::{
    HostServiceClient, WireRelaunchAttempt, WireRelaunchSummary, WireResponse, WireTree,
    verify_peer_credentials, verify_response_peer_pid,
};
pub use server::{ParentBinding, ServeOptions, serve};
pub(crate) use server::{idle_timeout_of, serve_at_revision};
pub use supervise::{SuperviseOptions, SuperviseSummary, supervise_child};

const SOCKET_DIR_NAME: &str = "host-service";
const SOCKET_FILE_NAME: &str = "host-service.sock";

/// Why a bind or connect through the open-folder address can fail: the address
/// goes through `/proc/self/fd`, so `/proc` must be mounted. English first,
/// Traditional Chinese second, like the refusals below.
const PROC_ADDRESS_NOTE: (&str, &str) = (
    "the socket address goes through /proc/self/fd, so /proc must be mounted",
    "通訊端位址經由 /proc/self/fd，需要掛載 /proc",
);

fn refusal(code: ErrorCode, en: &str, zh: &str, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: format!("{en} / {zh}"),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

pub fn socket_path(data_dir: &Path) -> PathBuf {
    data_dir.join(SOCKET_DIR_NAME).join(SOCKET_FILE_NAME)
}

// The bytes a unix socket address holds, without the closing zero.
const SOCKET_PATH_MAX_BYTES: usize = 107;

/// The address to bind or connect `path` with. A data folder can be too deep
/// for a socket address; the open folder then stands for its path, so that the
/// socket is still made and found in that folder. The address is valid while
/// the returned file is open.
pub(crate) fn socket_address(path: &Path) -> std::io::Result<(Option<File>, PathBuf)> {
    if path.as_os_str().len() <= SOCKET_PATH_MAX_BYTES {
        return Ok((None, path.to_path_buf()));
    }
    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(std::io::ErrorKind::InvalidInput.into());
    };
    let folder = File::options()
        .read(true)
        .custom_flags(libc::O_PATH | libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(folder)?;
    let address = PathBuf::from(format!("/proc/self/fd/{}", folder.as_raw_fd())).join(name);
    Ok((Some(folder), address))
}

pub fn build_supervisor(
    state: &StateInputs,
    execution: &ExecutionInputs,
    handles: &Arc<ServiceHandles>,
) -> (Supervisor, Arc<RelaunchLedger>) {
    let ledger = Arc::new(relaunch_ledger::relaunch_ledger(
        state.state.clone(),
        execution.clock.clone(),
    ));
    let sup = supervisor::supervisor(
        state.state.clone(),
        execution.process.clone(),
        execution.backend.clone(),
        handles.clone(),
        handles.clone(),
        handles.clone(),
        ledger.clone(),
    );
    (sup, ledger)
}

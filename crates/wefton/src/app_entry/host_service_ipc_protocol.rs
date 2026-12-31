use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_lifecycle::thin_client::{
    DEFAULT_CLIENT_TIMEOUT_MS, HostServiceQuery, HostServiceResponse, MAX_FRAME_BYTES,
};

use super::{SOCKET_DIR_NAME, refusal, socket_path};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub(super) enum WireRequest {
    Health,
    Status { project_id: String },
    Trees { project_id: String },
    Relaunch { project_id: String },
    Stop { project_id: String },
}

impl WireRequest {
    pub(super) fn project_id(&self) -> Option<&str> {
        match self {
            WireRequest::Health => None,
            WireRequest::Status { project_id }
            | WireRequest::Trees { project_id }
            | WireRequest::Relaunch { project_id }
            | WireRequest::Stop { project_id } => Some(project_id.as_str()),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireTree {
    pub tree_id: String,
    pub work_identity_ref: String,
    pub owner_epoch: u64,
    pub root_pid: u32,
    pub lifecycle_claim_ref: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireRelaunchSummary {
    pub total_attempts: usize,
    pub admitted_attempts: usize,
    pub latest_revision: u64,
    pub latest_attempt_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireRelaunchAttempt {
    pub attempt_id: String,
    pub owner_epoch: u64,
    pub ledger_revision: u64,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireResponse {
    Health {
        protocol_version: u32,
        server_pid: u32,
        boot_identity: String,
    },
    Status {
        #[serde(default)]
        recovery: serde_json::Value,
        protocol_version: u32,
        project_id: String,
        server_pid: u32,
        stop_intent_revision: u64,
        coordinator_admission: String,
        registered_trees: Vec<WireTree>,
        relaunch_summary: WireRelaunchSummary,
    },
    Trees {
        project_id: String,
        trees: Vec<WireTree>,
    },
    Relaunch {
        project_id: String,
        summary: WireRelaunchSummary,
        attempts: Vec<WireRelaunchAttempt>,
        #[serde(default)]
        history_truncated: bool,
    },
    Stopped {
        project_id: String,
        stop_intent_revision: u64,
        closed_trees: usize,
    },
    Error {
        code: String,
        reason: String,
        message: String,
    },
}

pub(super) fn wire_to_query(req: WireRequest) -> HostServiceQuery {
    match req {
        WireRequest::Health => HostServiceQuery::Health,
        WireRequest::Status { project_id } => HostServiceQuery::Status { project_id },
        WireRequest::Trees { project_id } => HostServiceQuery::Trees { project_id },
        WireRequest::Relaunch { project_id } => HostServiceQuery::Relaunch { project_id },
        WireRequest::Stop { project_id } => HostServiceQuery::Stop { project_id },
    }
}

const HISTORY_LIMIT: usize = 128;

pub(super) fn encode_response(response: &WireResponse) -> Vec<u8> {
    match serde_json::to_vec(response) {
        Ok(bytes) if bytes.len() <= MAX_FRAME_BYTES => bytes,
        _ => serde_json::to_vec(&error_to_wire(&refusal(
            ErrorCode::InvalidInput,
            "host-service response exceeds frame limit",
            "主機服務回應超過訊框限制",
            "host_service_frame_too_large",
        )))
        .expect("fixed error response is serializable"),
    }
}

pub(super) fn response_to_wire(resp: HostServiceResponse) -> WireResponse {
    match resp {
        HostServiceResponse::Health {
            protocol_version,
            server_pid,
            boot_identity,
        } => WireResponse::Health {
            protocol_version,
            server_pid,
            boot_identity,
        },
        HostServiceResponse::Status {
            protocol_version,
            project_id,
            server_pid,
            stop_intent_revision,
            coordinator_admission,
            registered_trees,
            relaunch_summary,
        } => WireResponse::Status {
            recovery: serde_json::Value::Null,
            protocol_version,
            project_id,
            server_pid,
            stop_intent_revision,
            coordinator_admission: format!("{coordinator_admission:?}"),
            registered_trees: registered_trees
                .into_iter()
                .map(|t| WireTree {
                    tree_id: t.tree_id,
                    work_identity_ref: t.work_identity_ref,
                    owner_epoch: t.owner_epoch,
                    root_pid: t.root_pid,
                    lifecycle_claim_ref: t.lifecycle_claim_ref,
                })
                .collect(),
            relaunch_summary: WireRelaunchSummary {
                total_attempts: relaunch_summary.total_attempts,
                admitted_attempts: relaunch_summary.admitted_attempts,
                latest_revision: relaunch_summary.latest_revision,
                latest_attempt_id: relaunch_summary.latest_attempt_id,
            },
        },
        HostServiceResponse::Trees { project_id, trees } => WireResponse::Trees {
            project_id,
            trees: trees
                .into_iter()
                .map(|t| WireTree {
                    tree_id: t.tree_id,
                    work_identity_ref: t.work_identity_ref,
                    owner_epoch: t.owner_epoch,
                    root_pid: t.root_pid,
                    lifecycle_claim_ref: t.lifecycle_claim_ref,
                })
                .collect(),
        },
        HostServiceResponse::Relaunch {
            project_id,
            summary,
            attempts,
        } => WireResponse::Relaunch {
            project_id,
            summary: WireRelaunchSummary {
                total_attempts: summary.total_attempts,
                admitted_attempts: summary.admitted_attempts,
                latest_revision: summary.latest_revision,
                latest_attempt_id: summary.latest_attempt_id,
            },
            // The ledger is in revision order. Keep the latest attempts and full totals.
            history_truncated: attempts.len() > HISTORY_LIMIT,
            attempts: attempts
                .into_iter()
                .rev()
                .take(HISTORY_LIMIT)
                .rev()
                .map(|a| WireRelaunchAttempt {
                    attempt_id: a.attempt_id,
                    owner_epoch: a.owner_epoch,
                    ledger_revision: a.ledger_revision,
                    status: a.status,
                })
                .collect(),
        },
        HostServiceResponse::Stopped {
            project_id,
            stop_intent_revision,
            closed_trees,
        } => WireResponse::Stopped {
            project_id,
            stop_intent_revision,
            closed_trees,
        },
    }
}

pub(super) fn error_to_wire(error: &WeftonError) -> WireResponse {
    let reason = match error.details.get("reason") {
        Some(JsonValue::String(s)) => s.clone(),
        _ => "host_service_error".into(),
    };
    WireResponse::Error {
        code: format!("{:?}", error.code),
        reason,
        message: error.message.clone(),
    }
}

pub(super) fn check_no_symlink(path: &Path) -> Result<(), WeftonError> {
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        return Err(refusal(
            ErrorCode::Forbidden,
            "refusing symlink in host-service socket path",
            "拒絕主機服務通訊端路徑中的符號連結",
            "host_service_symlink_refused",
        ));
    }
    Ok(())
}

pub(super) fn ensure_secure_socket_dir(data_dir: &Path) -> Result<PathBuf, WeftonError> {
    check_no_symlink(data_dir)?;
    let dir = data_dir.join(SOCKET_DIR_NAME);
    check_no_symlink(&dir)?;
    // Through the pin: a gone or replaced data folder fails instead of
    // being rebuilt for the socket. Gone and unreachable pass through
    // tagged so the service ends instead of retrying.
    let pin = wefton_storage::st_must_exist::pin_data_dir(data_dir)?;
    if !dir.exists()
        && let Err(error) = pin.create_below(&dir)
    {
        use wefton_storage::st_must_exist::{is_data_dir_gone, is_data_dir_unreachable};
        if is_data_dir_gone(&error) || is_data_dir_unreachable(&error) {
            return Err(error);
        }
        return Err(refusal(
            ErrorCode::IoError,
            "failed to create host-service socket dir",
            "無法建立主機服務通訊端目錄",
            "host_service_socket_dir_failed",
        ));
    }
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).map_err(|e| {
        refusal(
            ErrorCode::IoError,
            &format!("failed to secure host-service socket dir: {e}"),
            &format!("無法設定主機服務通訊端目錄權限：{e}"),
            "host_service_socket_dir_perms",
        )
    })?;
    let meta = fs::symlink_metadata(&dir).map_err(|_| {
        refusal(
            ErrorCode::IoError,
            "cannot inspect host-service socket dir",
            "無法檢查主機服務通訊端目錄",
            "host_service_socket_dir_failed",
        )
    })?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(refusal(
            ErrorCode::Forbidden,
            "host-service socket directory is not a regular directory",
            "主機服務通訊端目錄不是一般目錄",
            "host_service_symlink_refused",
        ));
    }
    let my_uid = rustix::process::geteuid().as_raw();
    if meta.uid() != my_uid {
        return Err(refusal(
            ErrorCode::Forbidden,
            "host-service socket directory owner mismatch",
            "主機服務通訊端目錄擁有者不相符",
            "host_service_owner_mismatch",
        ));
    }
    Ok(dir)
}

pub fn verify_peer_credentials(
    expected_uid: u32,
    peer_uid: u32,
    peer_pid: u32,
    pidfd_pid: Option<u32>,
) -> Result<u32, WeftonError> {
    if peer_uid != expected_uid {
        return Err(refusal(
            ErrorCode::Forbidden,
            "host-service peer UID mismatch",
            "主機服務對端使用者識別碼不相符",
            "host_service_peer_uid_mismatch",
        ));
    }
    if peer_pid == 0 {
        return Err(refusal(
            ErrorCode::Forbidden,
            "host-service peer PID invalid",
            "主機服務對端 PID 無效",
            "host_service_peer_auth_failed",
        ));
    }
    if pidfd_pid != Some(peer_pid) {
        return Err(refusal(
            ErrorCode::Forbidden,
            "host-service peer pidfd mismatch",
            "主機服務對端 pidfd 不相符",
            "host_service_peer_auth_failed",
        ));
    }
    Ok(peer_pid)
}

pub(super) fn verify_peer_same_uid(stream: &UnixStream) -> Result<u32, WeftonError> {
    let creds = rustix::net::sockopt::socket_peercred(stream).map_err(|_| {
        refusal(
            ErrorCode::Forbidden,
            "peer credentials unavailable on host-service socket",
            "無法取得主機服務通訊端對端憑證",
            "host_service_peer_auth_failed",
        )
    })?;
    let expected_uid = rustix::process::geteuid().as_raw();
    let peer_uid = creds.uid.as_raw();
    if peer_uid != expected_uid {
        return verify_peer_credentials(expected_uid, peer_uid, 0, None);
    }
    let pid = u32::try_from(creds.pid.as_raw_nonzero().get()).map_err(|_| {
        refusal(
            ErrorCode::Forbidden,
            "host-service peer PID invalid",
            "主機服務對端 PID 無效",
            "host_service_peer_auth_failed",
        )
    })?;
    let pidfd = wefton_process::linux_peer::peer_pidfd(stream).ok_or_else(|| {
        refusal(
            ErrorCode::Forbidden,
            "host-service peer pidfd unavailable (failing closed)",
            "無法取得主機服務對端 pidfd（採失敗關閉）",
            "host_service_peer_pidfd_unavailable",
        )
    })?;
    let info = fs::read_to_string(format!("/proc/self/fdinfo/{}", pidfd.as_raw_fd())).ok();
    let confirmed = info.as_deref().and_then(|text| {
        text.lines()
            .find_map(|line| line.strip_prefix("Pid:")?.trim().parse::<u32>().ok())
    });
    verify_peer_credentials(expected_uid, peer_uid, pid, confirmed)
}

pub fn verify_response_peer_pid(
    verified_peer_pid: u32,
    response: &WireResponse,
) -> Result<(), WeftonError> {
    let reported = match response {
        WireResponse::Health { server_pid, .. } | WireResponse::Status { server_pid, .. } => {
            Some(*server_pid)
        }
        _ => None,
    };
    if let Some(reported_pid) = reported
        && reported_pid != verified_peer_pid
    {
        return Err(refusal(
            ErrorCode::Forbidden,
            "host-service response server_pid does not match authenticated peer PID",
            "主機服務回應的 server_pid 與已驗證的對端 PID 不相符",
            "host_service_peer_pid_mismatch",
        ));
    }
    Ok(())
}

fn remaining_timeout(deadline: Instant) -> Result<Duration, WeftonError> {
    let now = Instant::now();
    if now >= deadline {
        return Err(refusal(
            ErrorCode::IoError,
            "host-service IPC deadline expired",
            "主機服務 IPC 截止時間已過期",
            "host_service_ipc_timeout",
        ));
    }
    Ok(deadline.saturating_duration_since(now))
}

/// A refused `connect`, with whether the address went through `/proc/self/fd`.
/// The note stays out of the I/O error: the refusal renders it inside each
/// language half, so the `en / zh` shape keeps exactly one separator.
pub(super) struct ConnectError {
    error: io::Error,
    via_proc: bool,
}

impl ConnectError {
    fn from_errno(errno: rustix::io::Errno, via_proc: bool) -> Self {
        Self {
            error: io::Error::from(errno),
            via_proc,
        }
    }

    fn from_io(error: io::Error, via_proc: bool) -> Self {
        Self { error, via_proc }
    }

    pub(super) fn kind(&self) -> io::ErrorKind {
        self.error.kind()
    }

    pub(super) fn via_proc(&self) -> bool {
        self.via_proc
    }

    fn refusal(&self) -> WeftonError {
        let (en, zh) = if self.via_proc {
            (
                format!(
                    "failed to connect to host-service socket: {}; {}",
                    self.error,
                    super::PROC_ADDRESS_NOTE.0
                ),
                format!(
                    "無法連線至主機服務通訊端：{}；{}",
                    self.error,
                    super::PROC_ADDRESS_NOTE.1
                ),
            )
        } else {
            (
                format!("failed to connect to host-service socket: {}", self.error),
                format!("無法連線至主機服務通訊端：{}", self.error),
            )
        };
        refusal(ErrorCode::NotFound, &en, &zh, "host_service_connect_failed")
    }
}

pub(super) fn connect(path: &Path) -> Result<UnixStream, ConnectError> {
    use rustix::net::{self, AddressFamily, SocketAddrUnix, SocketFlags, SocketType};
    // AF_UNIX returns EAGAIN when the accept queue is full. Fail promptly.
    let fd = net::socket_with(
        AddressFamily::UNIX,
        SocketType::STREAM,
        SocketFlags::NONBLOCK | SocketFlags::CLOEXEC,
        None,
    )
    .map_err(|errno| ConnectError::from_errno(errno, false))?;
    let (folder, address) =
        super::socket_address(path).map_err(|error| ConnectError::from_io(error, false))?;
    let via_proc = folder.is_some();
    let address =
        SocketAddrUnix::new(address).map_err(|errno| ConnectError::from_errno(errno, via_proc))?;
    net::connect(&fd, &address).map_err(|errno| ConnectError::from_errno(errno, via_proc))?;
    let stream = UnixStream::from(fd);
    stream
        .set_nonblocking(false)
        .map_err(|error| ConnectError::from_io(error, false))?;
    Ok(stream)
}

pub(super) struct FrameBudget<'a> {
    pub deadline: Instant,
    pub shutdown: Option<&'a AtomicBool>,
}

impl FrameBudget<'_> {
    pub fn remaining(&self) -> Result<Duration, WeftonError> {
        let remaining = remaining_timeout(self.deadline)?;
        if let Some(cancel) = self.shutdown {
            if cancel.load(Ordering::SeqCst) {
                return Err(refusal(
                    ErrorCode::IoError,
                    "host-service is shutting down",
                    "主機服務正在關閉",
                    "host_service_shutting_down",
                ));
            }
            return Ok(remaining.min(Duration::from_millis(25)));
        }
        Ok(remaining)
    }

    // A socket timeout bounds one syscall only. Recompute after every fragment.
    fn transfer(
        &self,
        size: usize,
        mut op: impl FnMut(usize, Duration) -> io::Result<usize>,
    ) -> Result<(), WeftonError> {
        let mut pos = 0;
        while pos < size {
            match op(pos, self.remaining()?) {
                Ok(n) if n > 0 => pos += n,
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock
                            | io::ErrorKind::TimedOut
                            | io::ErrorKind::Interrupted
                    ) =>
                {
                    continue;
                }
                _ => {
                    return Err(refusal(
                        ErrorCode::IoError,
                        "host-service IPC transfer failed",
                        "主機服務 IPC 傳輸失敗",
                        "host_service_ipc_io",
                    ));
                }
            }
        }
        self.remaining()?;
        Ok(())
    }

    pub fn write(&self, stream: &mut UnixStream, bytes: &[u8]) -> Result<(), WeftonError> {
        check_size(bytes.len())?;
        for chunk in [&(bytes.len() as u32).to_be_bytes()[..], bytes] {
            self.transfer(chunk.len(), |pos, timeout| {
                stream.set_write_timeout(Some(timeout))?;
                stream.write(&chunk[pos..])
            })?;
        }
        Ok(())
    }

    pub fn read(&self, stream: &mut UnixStream) -> Result<Vec<u8>, WeftonError> {
        let mut fill = |chunk: &mut [u8]| {
            self.transfer(chunk.len(), |pos, timeout| {
                stream.set_read_timeout(Some(timeout))?;
                stream.read(&mut chunk[pos..])
            })
        };
        let mut header = [0u8; 4];
        fill(&mut header)?;
        let len = u32::from_be_bytes(header) as usize;
        check_size(len)?;
        let mut body = vec![0u8; len];
        fill(&mut body)?;
        Ok(body)
    }
}

fn check_size(size: usize) -> Result<(), WeftonError> {
    if size == 0 || size > MAX_FRAME_BYTES {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "host-service IPC frame size is invalid or exceeds limit",
            "主機服務 IPC 訊框大小無效或超過限制",
            "host_service_frame_too_large",
        ));
    }
    Ok(())
}

fn validate_reply(request: &WireRequest, response: &WireResponse) -> Result<(), WeftonError> {
    use wefton_lifecycle::thin_client::PROTOCOL_VERSION;
    let matches = match (request, response) {
        (_, WireResponse::Error { .. })
        | (
            WireRequest::Health,
            WireResponse::Health {
                protocol_version: PROTOCOL_VERSION,
                ..
            },
        ) => true,
        (
            WireRequest::Status { project_id },
            WireResponse::Status {
                protocol_version: PROTOCOL_VERSION,
                project_id: returned,
                ..
            },
        )
        | (
            WireRequest::Trees { project_id },
            WireResponse::Trees {
                project_id: returned,
                ..
            },
        )
        | (
            WireRequest::Relaunch { project_id },
            WireResponse::Relaunch {
                project_id: returned,
                ..
            },
        )
        | (
            WireRequest::Stop { project_id },
            WireResponse::Stopped {
                project_id: returned,
                ..
            },
        ) => project_id == returned,
        _ => false,
    };
    if matches {
        Ok(())
    } else {
        Err(refusal(
            ErrorCode::IntegrityFailure,
            "host-service response does not match request or protocol",
            "主機服務回應與請求或通訊協定不相符",
            "host_service_response_mismatch",
        ))
    }
}

pub struct HostServiceClient {
    socket: PathBuf,
    timeout: Option<Duration>,
}

impl HostServiceClient {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            socket: socket_path(data_dir),
            timeout: None,
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    fn call(&self, request: &WireRequest) -> Result<WireResponse, WeftonError> {
        let timeout = self.timeout.unwrap_or_else(|| {
            let stop_ms = if matches!(request, WireRequest::Stop { .. }) {
                wefton_lifecycle::supervisor::WORK_DRAIN_TIMEOUT_MS + DEFAULT_CLIENT_TIMEOUT_MS
            } else {
                0
            };
            Duration::from_millis(DEFAULT_CLIENT_TIMEOUT_MS + stop_ms)
        });
        let budget = FrameBudget {
            deadline: Instant::now() + timeout,
            shutdown: None,
        };
        check_no_symlink(&self.socket)?;
        if let Some(parent) = self.socket.parent() {
            check_no_symlink(parent)?;
        }
        let meta = fs::symlink_metadata(&self.socket).map_err(|_| {
            refusal(
                ErrorCode::NotFound,
                "host-service socket is not available (service not running)",
                "主機服務通訊端無法使用（服務未執行）",
                "host_service_not_running",
            )
        })?;
        if meta.file_type().is_symlink() || !meta.file_type().is_socket() {
            return Err(refusal(
                ErrorCode::Forbidden,
                "host-service socket path is not a regular unix socket",
                "主機服務通訊端路徑不是一般 Unix 通訊端",
                "host_service_symlink_refused",
            ));
        }
        let my_uid = rustix::process::geteuid().as_raw();
        if meta.uid() != my_uid {
            return Err(refusal(
                ErrorCode::Forbidden,
                "host-service socket owner UID mismatch",
                "主機服務通訊端擁有者 UID 不相符",
                "host_service_peer_uid_mismatch",
            ));
        }
        budget.remaining()?;
        let mut stream = connect(&self.socket).map_err(|e| e.refusal())?;
        let verified_server_pid = verify_peer_same_uid(&stream)?;
        let payload = serde_json::to_vec(request).map_err(|_| {
            refusal(
                ErrorCode::InvalidInput,
                "failed to serialize host-service request",
                "無法序列化主機服務請求",
                "host_service_encode_failed",
            )
        })?;
        budget.write(&mut stream, &payload)?;
        let raw = budget.read(&mut stream)?;
        let response = serde_json::from_slice::<WireResponse>(&raw).map_err(|_| {
            refusal(
                ErrorCode::IntegrityFailure,
                "invalid host-service response payload",
                "無效的主機服務回應內容",
                "host_service_decode_failed",
            )
        })?;
        verify_response_peer_pid(verified_server_pid, &response)?;
        validate_reply(request, &response)?;
        budget.remaining()?;
        Ok(response)
    }

    pub fn health(&self) -> Result<WireResponse, WeftonError> {
        self.call(&WireRequest::Health)
    }

    pub fn status(&self, project_id: &str) -> Result<WireResponse, WeftonError> {
        self.call(&WireRequest::Status {
            project_id: project_id.into(),
        })
    }

    pub fn trees(&self, project_id: &str) -> Result<WireResponse, WeftonError> {
        self.call(&WireRequest::Trees {
            project_id: project_id.into(),
        })
    }

    pub fn relaunch(&self, project_id: &str) -> Result<WireResponse, WeftonError> {
        self.call(&WireRequest::Relaunch {
            project_id: project_id.into(),
        })
    }

    pub fn stop(&self, project_id: &str) -> Result<WireResponse, WeftonError> {
        self.call(&WireRequest::Stop {
            project_id: project_id.into(),
        })
    }
}

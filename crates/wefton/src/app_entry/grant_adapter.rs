use serde_json::{Value, json};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant, SystemTime};
use wefton_execution_ports::resource_grant::*;

const MAX_FRAME: u64 = 4096;
const NEXT: &str = "windows_grant_next_action: Obtain an authorized Windows build grant or use an approved Linux path. / 請取得授權的 Windows 建置許可，或使用已核准的 Linux 途徑。";

pub(super) struct Adapter {
    socket: PathBuf,
    uid: u32,
    busy: Arc<AtomicBool>,
}

pub(super) fn load(
    root: &Path,
    process: Arc<dyn wefton_execution_ports::process::ProcessPort>,
) -> ResourcePorts {
    let Some(Config {
        socket,
        uid,
        seat,
        class,
        authority,
        actions,
    }) = read_config(root)
    else {
        return ResourcePorts::default();
    };
    ResourcePorts::with_preflight(
        Arc::new(Adapter {
            socket,
            uid,
            busy: Arc::new(AtomicBool::new(false)),
        }),
        seat,
        class,
        authority,
    )
    .with_broker(Arc::new(super::resource_broker::NativeBroker(process)))
    .with_runtime_actions(actions)
}

struct Config {
    socket: PathBuf,
    uid: u32,
    seat: String,
    class: String,
    authority: String,
    actions: Option<Vec<String>>,
}

fn read_config(root: &Path) -> Option<Config> {
    let path = root.join("windows-build-controller.json");
    let meta = std::fs::symlink_metadata(&path).ok()?;
    if !meta.is_file()
        || meta.len() > MAX_FRAME
        || meta.mode() & 0o077 != 0
        || meta.uid() != rustix::process::geteuid().as_raw()
    {
        return None;
    }
    let bytes = std::fs::read(&path).ok()?;
    let config: Value = serde_json::from_slice(&bytes).ok()?;
    let scalar = |k| {
        let s = config.get(k)?.as_str()?;
        (!s.is_empty()
            && s.len() <= 80
            && s.bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_:.".contains(&c)))
        .then(|| s.to_owned())
    };
    let socket = PathBuf::from(config.get("socket")?.as_str()?);
    let uid = u32::try_from(config.get("uid")?.as_u64()?).ok()?;
    if !socket.is_absolute() || !socket.starts_with("/run") && !socket.starts_with(root) {
        return None;
    }
    let interactive_uid = rustix::process::geteuid().as_raw();
    let interactive_root = PathBuf::from(format!("/run/user/{interactive_uid}/wefton-controller"));
    // Both endpoints are under the independently verified /host/run mask.
    // A same-UID controller is admitted only under that user's runtime tree.
    let protected_endpoint = if uid == interactive_uid {
        socket.parent() == Some(interactive_root.as_path())
    } else {
        socket.starts_with("/run/wefton-controller")
    };
    if !protected_endpoint {
        return None;
    }
    let actions = config["runtime_actions"]
        .as_array()
        .filter(|actions| actions.len() <= 32)
        .and_then(|actions| {
            actions
                .iter()
                .map(|entry| {
                    entry
                        .as_str()
                        .filter(|value| super::resource_broker::wire::label(value))
                        .map(str::to_owned)
                })
                .collect()
        });
    Some(Config {
        socket,
        uid,
        seat: scalar("seat")?,
        class: scalar("build_class")?,
        authority: scalar("authority")?,
        actions,
    })
}

fn scope_json(scope: &GrantScopeV1) -> Value {
    json!({
        "project": scope.project, "dispatch_id": scope.dispatch_id,
        "generation": scope.generation, "resource":"windows-build", "seat": scope.seat,
        "build_class":scope.build_class, "authority":scope.authority,
    })
}

fn exchange(
    path: &Path,
    uid: u32,
    request: Value,
    timeout: Duration,
) -> Result<Value, &'static str> {
    use std::io::ErrorKind;
    const UNAVAILABLE: &str = "windows_grant_unavailable";
    fn wire_error(error: std::io::Error) -> &'static str {
        match error.kind() {
            ErrorKind::TimedOut | ErrorKind::WouldBlock => "windows_grant_timeout",
            _ => UNAVAILABLE,
        }
    }
    let parent = path.parent().ok_or(UNAVAILABLE)?;
    let directory = std::fs::symlink_metadata(parent).map_err(wire_error)?;
    let socket = std::fs::symlink_metadata(path).map_err(wire_error)?;
    if !directory.is_dir()
        || directory.uid() != uid
        || directory.mode() & 0o022 != 0
        || !socket.file_type().is_socket()
        || socket.uid() != uid
        || path.canonicalize().map_err(wire_error)?.as_path() != path
    {
        return Err(UNAVAILABLE);
    }
    let deadline = Instant::now() + timeout;
    let mut stream = super::resource_broker::wire::connect(path.to_str().ok_or(UNAVAILABLE)?)
        .map_err(wire_error)?;
    let credentials = rustix::net::sockopt::socket_peercred(&stream).map_err(|_| UNAVAILABLE)?;
    let actual = std::fs::symlink_metadata(path).map_err(wire_error)?;
    if credentials.uid.as_raw() != uid
        || actual.ino() != socket.ino()
        || actual.dev() != socket.dev()
    {
        return Err(UNAVAILABLE);
    }
    super::resource_broker::wire::write(&mut stream, &request, deadline).map_err(wire_error)?;
    let response = super::resource_broker::wire::read(&mut stream, deadline).map_err(wire_error)?;
    ["version", "op", "id", "scope"]
        .into_iter()
        .all(|key| response.get(key) == request.get(key))
        .then_some(response)
        .ok_or(UNAVAILABLE)
}

struct InFlight(Arc<AtomicBool>);
impl Drop for InFlight {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl Adapter {
    fn call(&self, request: Value, deadline: SystemTime) -> Result<Value, &'static str> {
        let timeout = deadline
            .duration_since(SystemTime::now())
            .ok()
            .filter(|time| !time.is_zero())
            .ok_or("windows_grant_timeout")?
            .min(Duration::from_millis(GRANT_DECISION_MAX_MS));
        if self.busy.swap(true, Ordering::AcqRel) {
            return Err("windows_grant_unavailable");
        }
        let guard = InFlight(self.busy.clone());
        let path = self.socket.clone();
        let uid = self.uid;
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("windows-grant".into())
            .spawn(move || {
                let reply = exchange(&path, uid, request, timeout);
                drop(guard);
                let _ = tx.send(reply);
            })
            .map_err(|_| "windows_grant_unavailable")?;
        match rx.recv_timeout(timeout) {
            Ok(response) => response,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err("windows_grant_timeout"),
            _ => Err("windows_grant_unavailable"),
        }
    }
}

fn refusal(scope: &GrantScopeV1) -> GrantRefusalV1 {
    GrantRefusalV1 {
        code: "windows_grant_denied".into(),
        authority: scope.authority.clone(),
        action: NEXT.into(),
    }
}

impl GrantAdapter for Adapter {
    fn request(&self, request: GrantRequestV1, deadline: SystemTime) -> GrantDecisionV1 {
        let request_frame = json!({"version":1,"op":"request","id":request.call_id,"scope":scope_json(&request.scope)});
        match self.call(request_frame, deadline) {
            Ok(response) if response["decision"] == "denied" => {
                GrantDecisionV1::Denied(refusal(&request.scope))
            }
            Ok(response) if response["decision"] == "granted" => {
                let lease = response["lease"]
                    .as_str()
                    .filter(|s| !s.is_empty() && s.len() <= 512);
                let expiry = response["expires_ms"]
                    .as_u64()
                    .and_then(|v| std::time::UNIX_EPOCH.checked_add(Duration::from_millis(v)));
                match (lease, expiry) {
                    (Some(lease), Some(expires_at)) if expires_at > SystemTime::now() => {
                        GrantDecisionV1::Granted {
                            lease: GrantLeaseToken::from_controller(lease.into()),
                            expires_at,
                        }
                    }
                    _ => GrantDecisionV1::Unavailable {
                        code: "windows_grant_unavailable".into(),
                        action: NEXT.into(),
                    },
                }
            }
            response => GrantDecisionV1::Unavailable {
                code: response.err().unwrap_or("windows_grant_unavailable").into(),
                action: NEXT.into(),
            },
        }
    }

    fn consume(&self, request: GrantUseV1, deadline: SystemTime) -> GrantUseOutcomeV1 {
        let frame = json!({"version":1,"op":"consume","id":request.use_id,"scope":scope_json(&request.scope),
            "lease": request.lease.for_controller(), "action": request.action});
        match self.call(frame, deadline) {
            Ok(response) if response["decision"] == "denied" => {
                GrantUseOutcomeV1::Refused(refusal(&request.scope))
            }
            Ok(response) if response["decision"] == "started" => match response["job_ref"].as_str()
            {
                Some(id) if super::resource_broker::wire::label(id) => {
                    GrantUseOutcomeV1::Started { job_ref: id.into() }
                }
                _ => GrantUseOutcomeV1::Unavailable {
                    code: "windows_grant_unavailable".into(),
                    action: NEXT.into(),
                },
            },
            response => GrantUseOutcomeV1::Unavailable {
                code: response.err().unwrap_or("windows_grant_unavailable").into(),
                action: NEXT.into(),
            },
        }
    }

    fn release(&self, request: GrantReleaseV1, deadline: SystemTime) -> ReleaseOutcomeV1 {
        let frame = json!({"version":1,"op":"release","id":request.release_id,"scope":scope_json(&request.scope),
            "lease": request.lease.for_controller()});
        match self
            .call(frame, deadline)
            .ok()
            .and_then(|value| value["decision"].as_str().map(str::to_owned))
            .as_deref()
        {
            Some("released") => ReleaseOutcomeV1::Released,
            Some("already_released") => ReleaseOutcomeV1::AlreadyReleased,
            Some("already_consumed") => ReleaseOutcomeV1::AlreadyConsumed,
            _ => ReleaseOutcomeV1::Unavailable {
                code: "windows_grant_unavailable".into(),
                action: NEXT.into(),
            },
        }
    }
}

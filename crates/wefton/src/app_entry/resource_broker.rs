#[path = "resource_broker/wire.rs"]
pub(super) mod wire;

#[cfg(test)]
#[path = "resource_broker/tests.rs"]
mod tests;

use super::worker_cli::{peer, pid_matches};
use std::io;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant, SystemTime};
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
use wefton_contracts::platform_tree_records::{
    ProcessTreeIdentity, TreeLivenessRequest, TreeLivenessStatus,
};
use wefton_execution_ports::{process::ProcessPort, resource_grant::*};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

const MAX_PEER_FRAME: Duration = Duration::from_secs(2);
const MAX_TREE_PROOF: Duration = Duration::from_millis(500);

fn unavailable() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "Windows grant broker unavailable / Windows 建置授權代理無法使用".into(),
        details: [(
            "reason".into(),
            JsonValue::String("windows_grant_unavailable".into()),
        )]
        .into(),
    }
}

pub(super) struct NativeBroker(pub(super) Arc<dyn ProcessPort>);

struct State {
    deadline: Instant,
    revoked: AtomicBool,
    tree: Mutex<Option<ProcessTreeIdentity>>,
    process: Arc<dyn ProcessPort>,
}

struct Session {
    root: PathBuf,
    binding: ResourceLaunchBinding,
    state: Arc<State>,
}

pub(super) fn socket_identity(path: &Path) -> io::Result<String> {
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.file_type().is_socket()
        || meta.uid() != rustix::process::geteuid().as_raw()
        || meta.mode() & 0o077 != 0
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(format!("{}:{}", meta.dev(), meta.ino()))
}

impl ResourceBrokerPort for NativeBroker {
    fn open(
        &self,
        broker: BrokerBindingV1,
        handler: Arc<BrokerHandler>,
        deadline: SystemTime,
    ) -> Result<BrokerSession, WeftonError> {
        let budget = deadline
            .duration_since(SystemTime::now())
            .map_err(|_| unavailable())?;
        if budget.is_zero() {
            return Err(unavailable());
        }
        let deadline = Instant::now().checked_add(budget).ok_or_else(unavailable)?;
        let id = wefton_foundation::core_ids::new_id("broker")?;
        let root = Path::new("/tmp").join(wefton_foundation::core_ids::opaque_id_text(&id));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&root)
            .map_err(|_| unavailable())?;
        let opened = (|| -> io::Result<_> {
            let socket = root.join("endpoint");
            let listener = UnixListener::bind(&socket)?;
            std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))?;
            listener.set_nonblocking(true)?;
            let identity = socket_identity(&socket)?;
            Ok((listener, socket, identity))
        })();
        let (listener, socket, identity) = match opened {
            Ok(value) => value,
            Err(_) => {
                let _ = std::fs::remove_file(root.join("endpoint"));
                let _ = std::fs::remove_dir(root);
                return Err(unavailable());
            }
        };
        let state = Arc::new(State {
            deadline,
            revoked: AtomicBool::new(false),
            tree: Mutex::new(None),
            process: self.0.clone(),
        });
        let session = BrokerSession::new(Box::new(Session {
            root,
            binding: ResourceLaunchBinding {
                broker,
                pinned_socket: socket,
                socket_identity: identity,
            },
            state: state.clone(),
        }));
        std::thread::Builder::new()
            .name("resource-broker".into())
            .spawn(move || serve(listener, &state, &*handler))
            .map_err(|_| unavailable())?;
        Ok(session)
    }
}

impl BrokerSessionPort for Session {
    fn launch_binding(&self) -> &ResourceLaunchBinding {
        &self.binding
    }

    fn bind_tree(&self, identity: &ProcessTreeIdentity) -> Result<(), WeftonError> {
        let mut tree = self.state.tree.lock().map_err(|_| unavailable())?;
        if tree.is_some()
            || !self.state.active()
            || identity.scope.project_id.as_deref() != Some(&self.binding.broker.scope.project)
            || socket_identity(&self.binding.pinned_socket).ok().as_ref()
                != Some(&self.binding.socket_identity)
            || !self.state.verify(identity, self.state.deadline)
        {
            return Err(unavailable());
        }
        *tree = Some(identity.clone());
        Ok(())
    }

    fn revoke(&self) {
        self.state.revoked.store(true, Ordering::Release);
        if socket_identity(&self.binding.pinned_socket).ok().as_ref()
            == Some(&self.binding.socket_identity)
        {
            let _ = std::fs::remove_file(&self.binding.pinned_socket);
        }
        let _ = std::fs::remove_dir(&self.root);
    }
}

impl State {
    fn active(&self) -> bool {
        !self.revoked.load(Ordering::Acquire) && Instant::now() < self.deadline
    }

    fn verify(&self, tree: &ProcessTreeIdentity, until: Instant) -> bool {
        if tree.tree_id.is_empty()
            || tree.supervision_ref.is_empty()
            || tree.mechanism_evidence_ref.is_empty()
            || tree.root_pid < 2
            || !self.active()
        {
            return false;
        }
        let mut request = TreeLivenessRequest {
            interface_revision: tree.interface_revision.clone(),
            schema_version: tree.schema_version,
            request_id: tree.request_id.clone(),
            scope: tree.scope.clone(),
            reason_code: "broker_peer_binding".into(),
            tree: tree.clone(),
            fresh: true,
            deadline: PlatformDeadline {
                operation_id: tree.request_id.clone(),
                phase: "broker_peer_binding".into(),
                remaining_ms: 0,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Unconfirmed,
            },
        };
        verify_before(until.min(Instant::now() + MAX_TREE_PROOF), |remaining_ms| {
            if !self.active() {
                return Some(false);
            }
            request.deadline.remaining_ms = remaining_ms;
            let Ok(result) = self.process.check_fresh_identity(&request) else {
                return Some(false);
            };
            if result.scope != request.scope || result.request_id != request.request_id {
                return Some(false);
            }
            // A concurrent bounded exit poll may briefly hold the owned-tree
            // registry or slot. Only positive fresh evidence can admit a peer.
            match result.status {
                TreeLivenessStatus::Unconfirmed => None,
                TreeLivenessStatus::AliveMatch => Some(result.evidence.iter().any(|evidence| {
                    evidence.owned_scope == tree.supervision_ref
                        && evidence.evidence_ref == tree.mechanism_evidence_ref
                })),
                _ => Some(false),
            }
        })
    }
}

fn verify_before(until: Instant, mut check: impl FnMut(u64) -> Option<bool>) -> bool {
    loop {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return false;
        }
        if let Some(verified) = check(u64::try_from(left.as_millis()).unwrap_or(u64::MAX).max(1)) {
            return verified && Instant::now() < until;
        }
        std::thread::sleep(
            until
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(5)),
        );
    }
}

fn serve(listener: UnixListener, state: &State, handler: &BrokerHandler) {
    while state.active() {
        match listener.accept() {
            Ok((socket, _)) => handle(socket, state, handler),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(10))
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return,
        }
    }
}

fn handle(mut socket: UnixStream, state: &State, handler: &BrokerHandler) {
    let Some((pid, pidfd)) = peer(&socket) else {
        return;
    };
    let Some(tree) = state.tree.lock().ok().and_then(|tree| tree.clone()) else {
        return;
    };
    let deadline = state.deadline.min(Instant::now() + MAX_PEER_FRAME);
    let Ok(frame) = wire::read(&mut socket, deadline) else {
        return;
    };
    let Some(call) = wire::decode_call(&frame) else {
        return;
    };
    if !pid_matches(&pidfd, pid)
        || !state.verify(&tree, deadline)
        || !wefton_process::process_group::live_descendants(&tree)
            .is_ok_and(|members| members.contains(&pid))
        || !pid_matches(&pidfd, pid)
        || !state.active()
    {
        return;
    }
    let reply = handler(call.clone());
    if reply.nonce == call.nonce && state.active() {
        let _ = wire::write(
            &mut socket,
            &wire::reply(&reply, &call),
            state.deadline.min(Instant::now() + MAX_PEER_FRAME),
        );
    }
}

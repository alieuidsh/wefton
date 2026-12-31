#![allow(dead_code, unused_imports)]

use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

use wefton_contracts::platform_records::PlatformScope;
use wefton_contracts::platform_tree_records::{
    AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism, TreeCloseRequest, TreeCloseResult,
    TreeCloseStatus, TreeLivenessRequest, TreeLivenessResult,
};
use wefton_execution_ports::process::{ChildHandle, ProcessPort, ProcessSpawnRequest};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError, wefton_error};
use wefton_foundation::redact::held_value_registry;
use wefton_review::review_history::review_history;
use wefton_state_ports::filesystem::{
    AcquisitionRequest, EntryIdentity, EntryKind, FilesystemBoundary, FilesystemPort, LeaseOptions,
    OwnedEntry, PinnedEntry,
};

pub(crate) fn err(code: ErrorCode, message: &str) -> WeftonError {
    wefton_error(code, message, &BTreeMap::new(), &held_value_registry())
}

pub(crate) fn identity_of(path: &Path) -> EntryIdentity {
    let meta = std::fs::metadata(path).expect("meta");
    EntryIdentity {
        device: 1,
        inode: path
            .to_string_lossy()
            .bytes()
            .fold(0u64, |a, b| a.wrapping_mul(31).wrapping_add(b as u64)),
        birth_time: meta.created().unwrap_or(UNIX_EPOCH),
        kind: if meta.is_dir() {
            EntryKind::Directory
        } else {
            EntryKind::File
        },
    }
}

pub(crate) struct Pin {
    path: PathBuf,
    id: EntryIdentity,
}

impl PinnedEntry for Pin {
    fn identity(&self) -> Option<EntryIdentity> {
        Some(self.id.clone())
    }

    fn check(&self) -> Result<(), WeftonError> {
        if !self.path.exists() {
            return Err(err(ErrorCode::NotFound, "pinned path missing"));
        }
        Ok(())
    }

    fn check_parents(&self) -> Result<(), WeftonError> {
        Ok(())
    }

    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

pub(crate) struct Boundary {
    root: PathBuf,
    removed: Arc<Mutex<Vec<PathBuf>>>,
}

impl FilesystemBoundary for Boundary {
    fn new_child_destination(
        &self,
        _relative: &std::path::Path,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::RenameDestination>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "new_child_destination is unsupported here".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }
    fn identity(&self) -> EntryIdentity {
        identity_of(&self.root)
    }

    fn validate_for_launch(&self) -> Result<(), WeftonError> {
        Ok(())
    }

    fn lease(
        &self,
        _relative: &Path,
        _options: &LeaseOptions,
    ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        Err(err(ErrorCode::Unsupported, "lease unused"))
    }

    fn stat(&self, relative: &Path) -> Result<Option<EntryIdentity>, WeftonError> {
        let full = self.root.join(relative);
        Ok(full.exists().then(|| identity_of(&full)))
    }

    fn list(&self, relative: &Path) -> Result<Vec<PathBuf>, WeftonError> {
        let full = self.root.join(relative);
        let entries =
            std::fs::read_dir(&full).map_err(|e| err(ErrorCode::IoError, &e.to_string()))?;
        Ok(entries
            .map(|e| relative.join(e.expect("entry").file_name()))
            .collect())
    }

    fn read(&self, relative: &Path) -> Result<Vec<u8>, WeftonError> {
        if relative.to_string_lossy().contains("unreadable") {
            return Err(err(ErrorCode::IoError, "simulated unreadable file"));
        }
        std::fs::read(self.root.join(relative)).map_err(|e| err(ErrorCode::IoError, &e.to_string()))
    }

    fn create_file(
        &self,
        relative: &Path,
        bytes: &[u8],
        _permissions: u32,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        let full = self.root.join(relative);
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent).expect("parent");
        }
        std::fs::write(&full, bytes).map_err(|e| err(ErrorCode::IoError, &e.to_string()))?;
        Ok(Box::new(OwnedPath {
            path: full,
            removed: self.removed.clone(),
        }))
    }

    fn create_directory(&self, relative: &Path) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        let full = self.root.join(relative);
        std::fs::create_dir(&full).map_err(|e| err(ErrorCode::IoError, &e.to_string()))?;
        Ok(Box::new(OwnedPath {
            path: full,
            removed: self.removed.clone(),
        }))
    }

    fn read_link(&self, _relative: &Path) -> Result<Option<PathBuf>, WeftonError> {
        Err(err(ErrorCode::Unsupported, "read_link unused"))
    }

    fn create_symlink(
        &self,
        _relative: &Path,
        _target: &Path,
        _directory: bool,
    ) -> Result<(), WeftonError> {
        Err(err(ErrorCode::Unsupported, "create_symlink unused"))
    }

    fn remove_link(&self, _relative: &Path) -> Result<(), WeftonError> {
        Err(err(ErrorCode::Unsupported, "remove_link unused"))
    }

    fn remove_tree(&self, relative: &Path) -> Result<(), WeftonError> {
        let full = self.root.join(relative);
        self.removed
            .lock()
            .expect("removed paths")
            .push(full.clone());
        std::fs::remove_dir_all(full).map_err(|e| err(ErrorCode::IoError, &e.to_string()))
    }

    fn acquire_owned(
        &self,
        relative: &Path,
        _expected: &EntryIdentity,
        _ownership_ref: &str,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        let full = self.root.join(relative);
        if !full.exists() {
            return Err(err(ErrorCode::NotFound, "missing"));
        }
        Ok(Box::new(OwnedPath {
            path: full,
            removed: self.removed.clone(),
        }))
    }

    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

pub(crate) struct OwnedPath {
    path: PathBuf,
    removed: Arc<Mutex<Vec<PathBuf>>>,
}

impl wefton_state_ports::filesystem::RenameDestination for OwnedPath {}

impl OwnedEntry for OwnedPath {
    fn identity(&self) -> EntryIdentity {
        identity_of(&self.path)
    }

    fn write(&mut self, bytes: &[u8], _permissions: u32) -> Result<(), WeftonError> {
        std::fs::write(&self.path, bytes).map_err(|e| err(ErrorCode::IoError, &e.to_string()))
    }

    fn rename(
        &mut self,
        _destination: &mut dyn wefton_state_ports::filesystem::RenameDestination,
    ) -> Result<(), WeftonError> {
        Err(err(ErrorCode::Unsupported, "rename unused"))
    }

    fn remove(self: Box<Self>) -> Result<(), WeftonError> {
        self.removed
            .lock()
            .expect("removed paths")
            .push(self.path.clone());
        if self.path.is_dir() {
            std::fs::remove_dir_all(&self.path).map_err(|e| err(ErrorCode::IoError, &e.to_string()))
        } else {
            std::fs::remove_file(&self.path).map_err(|e| err(ErrorCode::IoError, &e.to_string()))
        }
    }
}

pub(crate) struct Fs {
    removed: Arc<Mutex<Vec<PathBuf>>>,
    data: Option<PathBuf>,
}

impl FilesystemPort for Fs {
    fn allocate_disposable_copy(
        &self,
        _source: &wefton_state_ports::filesystem::AcquisitionRequest,
        _cwd: &std::path::Path,
        _parent: &std::path::Path,
    ) -> Result<
        wefton_state_ports::filesystem::DisposableCopy,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "allocate_disposable_copy is unsupported here".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }
    fn entry_stat(
        &self,
        _path: &Path,
    ) -> Result<wefton_state_ports::filesystem::EntryStat, WeftonError> {
        Err(err(ErrorCode::Unsupported, "entry_stat unused"))
    }

    fn real_path(&self, _path: &Path) -> Result<PathBuf, WeftonError> {
        Err(err(ErrorCode::Unsupported, "real_path unused"))
    }

    fn readable_dir(&self, _path: &Path) -> Result<bool, WeftonError> {
        Err(err(ErrorCode::Unsupported, "readable_dir unused"))
    }

    fn bound_data_root(&self) -> Result<PathBuf, WeftonError> {
        self.data
            .clone()
            .ok_or_else(|| err(ErrorCode::Forbidden, "fake data root is unbound"))
    }

    fn checked_path(
        &self,
        path: &Path,
        allow_missing: bool,
    ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        if !path.exists() && !allow_missing {
            return Err(err(ErrorCode::NotFound, "missing"));
        }
        Ok(Box::new(Pin {
            path: path.to_path_buf(),
            id: identity_of(path),
        }))
    }

    fn acquire(
        &self,
        request: &AcquisitionRequest,
    ) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
        Ok(Box::new(Boundary {
            root: request.registered_source.clone(),
            removed: self.removed.clone(),
        }))
    }
}

pub(crate) enum Reply {
    Exit(i32, String),
    Stderr(String),
    Interlocked,
}

pub(crate) struct WaitForStderr(std::sync::mpsc::Receiver<()>);

impl std::io::Read for WaitForStderr {
    fn read(&mut self, _buffer: &mut [u8]) -> std::io::Result<usize> {
        self.0
            .recv_timeout(std::time::Duration::from_secs(60))
            .map_err(|_| std::io::Error::other("stderr was not read"))?;
        Ok(0)
    }
}

pub(crate) struct SignalStderr(Option<std::sync::mpsc::Sender<()>>);

impl std::io::Read for SignalStderr {
    fn read(&mut self, _buffer: &mut [u8]) -> std::io::Result<usize> {
        if let Some(sender) = self.0.take() {
            let _ = sender.send(());
        }
        Ok(0)
    }
}

pub(crate) type Route = Arc<dyn Fn(&str, &[String]) -> Reply + Send + Sync>;
pub(crate) type TestPipe = Box<dyn std::io::Read + Send>;
pub(crate) type TestReply = (i32, TestPipe, TestPipe);

pub(crate) struct Proc {
    route: Route,
    seen_deadline_ms: Mutex<Option<u64>>,
    count: Mutex<usize>,
    exits: Mutex<BTreeMap<String, i32>>,
    closes: Mutex<usize>,
}

pub(crate) fn fake_proc(route: Route) -> Arc<Proc> {
    Arc::new(Proc {
        route,
        seen_deadline_ms: Mutex::new(None),
        count: Mutex::new(0),
        exits: Mutex::new(BTreeMap::new()),
        closes: Mutex::new(0),
    })
}

pub(crate) fn tree(id: &str) -> ProcessTreeIdentity {
    ProcessTreeIdentity {
        interface_revision: "r1".into(),
        schema_version: 1,
        request_id: "req".into(),
        scope: PlatformScope {
            os: "linux".into(),
            user_identity: "user".into(),
            data_dir_identity: "data".into(),
            project_id: None,
        },
        reason_code: "review".into(),
        tree_id: id.into(),
        work_identity_ref: "work".into(),
        owner_epoch: 1,
        boot_identity: "boot".into(),
        root_pid: 1,
        root_start_identity: "start".into(),
        supervision_ref: "sup".into(),
        supervision_mechanism: SupervisionMechanism::Job,
        assignment_status: AssignmentStatus::Verified,
        mechanism_evidence_ref: "evidence".into(),
        lifecycle_claim_ref: "claim".into(),
        backend_invocation_id: "invoke".into(),
        launch_version_ref: "launch".into(),
        created_at: UNIX_EPOCH,
        last_verified_at: UNIX_EPOCH,
    }
}

impl ProcessPort for Proc {
    fn git_runner(&self) -> &dyn wefton_execution_ports::process::GitRunPort {
        &crate::plain_git::PlainGit
    }

    fn wait_exit(
        &self,
        tree: &ProcessTreeIdentity,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<Option<wefton_execution_ports::process::ChildExit>, WeftonError> {
        let code = self
            .exits
            .lock()
            .expect("exits")
            .get(&tree.tree_id)
            .copied()
            .unwrap_or(0);
        Ok(Some(wefton_execution_ports::process::ChildExit {
            exit_code: Some(code),
            signal: None,
        }))
    }

    fn spawn_detached(
        &self,
        _request: &ProcessSpawnRequest,
    ) -> Result<ProcessTreeIdentity, WeftonError> {
        Err(err(ErrorCode::Unsupported, "spawn_detached unused"))
    }

    fn spawn(&self, request: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        self.seen_deadline_ms
            .lock()
            .expect("deadline")
            .replace(request.deadline.remaining_ms);
        let n = {
            let mut count = self.count.lock().expect("spawn count");
            *count += 1;
            *count
        };
        let reply = (self.route)(&request.command, &request.argv);
        let (code, stdout, stderr): TestReply = match reply {
            Reply::Exit(code, text) => (
                code,
                Box::new(Cursor::new(text.into_bytes())),
                Box::new(Cursor::new(Vec::new())),
            ),
            Reply::Stderr(text) => (
                0,
                Box::new(Cursor::new(Vec::new())),
                Box::new(Cursor::new(text.into_bytes())),
            ),
            Reply::Interlocked => {
                let (sender, receiver) = std::sync::mpsc::channel();
                (
                    0,
                    Box::new(WaitForStderr(receiver)),
                    Box::new(SignalStderr(Some(sender))),
                )
            }
        };
        let id = format!("tree-{n}");
        self.exits.lock().expect("exits").insert(id.clone(), code);
        Ok(ChildHandle {
            tree: tree(&id),
            stdin: Box::new(std::io::sink()),
            stdout,
            stderr,
        })
    }

    fn check_fresh_identity(
        &self,
        _request: &TreeLivenessRequest,
    ) -> Result<TreeLivenessResult, WeftonError> {
        Err(err(ErrorCode::Unsupported, "liveness unused"))
    }

    fn sample_activity(
        &self,
        _tree: &ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        Err(err(ErrorCode::Unsupported, "activity unused"))
    }

    fn close_tree(&self, request: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> {
        *self.closes.lock().expect("close count") += 1;
        let code = self
            .exits
            .lock()
            .expect("exits")
            .get(&request.tree.tree_id)
            .copied()
            .unwrap_or(1);
        Ok(TreeCloseResult {
            interface_revision: request.interface_revision.clone(),
            schema_version: request.schema_version,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: request.reason_code.clone(),
            status: TreeCloseStatus::VerifiedDead,
            tree_id: request.tree.tree_id.clone(),
            verified_scopes: Vec::new(),
            unconfirmed_scopes: Vec::new(),
            exit_code: Some(code),
            signal: None,
            pending_operation_id: None,
        })
    }
}

pub(crate) fn history_over(route: Route) -> Arc<wefton_review::review_history::ReviewHistory> {
    Arc::new(review_history(
        fake_proc(route),
        Arc::new(Fs {
            removed: Arc::new(Mutex::new(Vec::new())),
            data: None,
        }),
    ))
}

/// The real door: real processes and a real data root, for checks that must
/// tell a clean worktree from a changed one.
pub(crate) fn history_real(data: &Path) -> Arc<wefton_review::review_history::ReviewHistory> {
    Arc::new(review_history(
        Arc::new(wefton_process::tree_supervision::native_tree_supervisor(
            false,
        )),
        Arc::new(Fs {
            removed: Arc::new(Mutex::new(Vec::new())),
            data: Some(data.to_path_buf()),
        }),
    ))
}

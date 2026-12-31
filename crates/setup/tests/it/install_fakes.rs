#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

use wefton_contracts::activity_event::ProcessActivitySample;
use wefton_contracts::platform_records::PlatformDeadline;
use wefton_contracts::platform_records::PlatformScope;
use wefton_contracts::platform_tree_records::{
    AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism, TreeCloseMode, TreeCloseRequest,
    TreeCloseResult, TreeCloseStatus, TreeLivenessRequest, TreeLivenessResult,
};
use wefton_execution_ports::process::{ChildExit, ChildHandle, ProcessPort, ProcessSpawnRequest};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_state_ports::filesystem::{
    AcquisitionRequest, EntryIdentity, EntryKind, EntryStat, FilesystemBoundary, FilesystemPort,
    LeaseOptions, OwnedEntry, PinnedEntry,
};

#[derive(Clone)]
pub(crate) enum Reply {
    Exit(i32, String),
    SpawnFail,
    Timeout,
}

pub(crate) type Route = Arc<dyn Fn(&str, &[String]) -> Reply + Send + Sync>;

pub(crate) fn err(code: ErrorCode, message: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.to_string(),
        details: BTreeMap::new(),
    }
}

#[derive(Default)]
pub(crate) struct Shared {
    pub(crate) links: BTreeSet<PathBuf>,
    pub(crate) writes: Vec<PathBuf>,
    pub(crate) dirs: Vec<PathBuf>,
    pub(crate) removes: usize,
    pub(crate) fail_write: Option<PathBuf>,
    pub(crate) swap: Option<(PathBuf, PathBuf)>,
}

#[derive(Clone, Default)]
pub(crate) struct Disk(pub(crate) Arc<Mutex<Shared>>);

impl Disk {
    fn linked(&self, path: &Path) -> bool {
        self.0
            .lock()
            .unwrap()
            .links
            .iter()
            .any(|l| path.starts_with(l))
    }

    fn refuse(&self, path: &Path) -> WeftonError {
        err(
            ErrorCode::Forbidden,
            &format!("Refused: linked entry: {}", path.display()),
        )
    }

    fn write_op(
        &self,
        path: &Path,
        op: impl FnOnce() -> std::io::Result<()>,
    ) -> Result<(), WeftonError> {
        if self.linked(path) {
            return Err(self.refuse(path));
        }
        {
            let mut s = self.0.lock().unwrap();
            if s.fail_write.as_deref() == Some(path) {
                s.fail_write = None;
                return Err(err(ErrorCode::IoError, "write failed"));
            }
        }
        op().map_err(|e| err(ErrorCode::IoError, &e.to_string()))?;
        self.0.lock().unwrap().writes.push(path.to_path_buf());
        let swap = self.0.lock().unwrap().swap.take();
        if let Some((dir, saved)) = swap {
            std::fs::rename(&dir, &saved).map_err(|e| err(ErrorCode::IoError, &e.to_string()))?;
            self.0.lock().unwrap().links.insert(dir);
        }
        Ok(())
    }
}

fn identity_of(path: &Path) -> EntryIdentity {
    let kind = if path.is_dir() {
        EntryKind::Directory
    } else {
        EntryKind::File
    };
    EntryIdentity {
        device: 0,
        inode: 0,
        birth_time: UNIX_EPOCH,
        kind,
    }
}

impl FilesystemPort for Disk {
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
    fn entry_stat(&self, _path: &Path) -> Result<EntryStat, WeftonError> {
        Err(err(
            ErrorCode::Unsupported,
            "entry_stat is not used by these rows",
        ))
    }

    fn real_path(&self, _path: &Path) -> Result<PathBuf, WeftonError> {
        Err(err(
            ErrorCode::Unsupported,
            "real_path is not used by these rows",
        ))
    }

    fn readable_dir(&self, _path: &Path) -> Result<bool, WeftonError> {
        Err(err(
            ErrorCode::Unsupported,
            "readable_dir is not used by these rows",
        ))
    }

    fn checked_path(
        &self,
        path: &Path,
        allow_missing: bool,
    ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        if self.linked(path) {
            return Err(self.refuse(path));
        }
        if !allow_missing && !path.exists() {
            return Err(err(ErrorCode::NotFound, "missing"));
        }
        Ok(Box::new(Pinned {
            path: path.to_path_buf(),
            disk: self.clone(),
        }))
    }

    fn acquire(
        &self,
        request: &AcquisitionRequest,
    ) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
        Ok(Box::new(Boundary {
            root: request.registered_source.clone(),
            disk: self.clone(),
        }))
    }
}

struct Pinned {
    path: PathBuf,
    disk: Disk,
}

impl PinnedEntry for Pinned {
    fn identity(&self) -> Option<EntryIdentity> {
        self.path.exists().then(|| identity_of(&self.path))
    }

    fn check(&self) -> Result<(), WeftonError> {
        if self.disk.linked(&self.path) {
            Err(self.disk.refuse(&self.path))
        } else {
            Ok(())
        }
    }

    fn check_parents(&self) -> Result<(), WeftonError> {
        match self.path.parent() {
            Some(parent) if self.disk.linked(parent) => Err(self.disk.refuse(parent)),
            _ => Ok(()),
        }
    }

    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

struct Boundary {
    root: PathBuf,
    disk: Disk,
}

impl Boundary {
    fn full(&self, rel: &Path) -> PathBuf {
        self.root.join(rel)
    }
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
    fn read_link(&self, _relative: &Path) -> Result<Option<PathBuf>, WeftonError> {
        Err(err(
            ErrorCode::Unsupported,
            "link operations are not modelled by this fake",
        ))
    }
    fn create_symlink(
        &self,
        _relative: &Path,
        _target: &Path,
        _directory: bool,
    ) -> Result<(), WeftonError> {
        Err(err(
            ErrorCode::Unsupported,
            "link operations are not modelled by this fake",
        ))
    }
    fn remove_link(&self, _relative: &Path) -> Result<(), WeftonError> {
        Err(err(
            ErrorCode::Unsupported,
            "link operations are not modelled by this fake",
        ))
    }
    fn remove_tree(&self, _relative: &Path) -> Result<(), WeftonError> {
        Err(err(
            ErrorCode::Unsupported,
            "link operations are not modelled by this fake",
        ))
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
        Err(err(
            ErrorCode::Unsupported,
            "lease is not used by these rows",
        ))
    }

    fn stat(&self, relative: &Path) -> Result<Option<EntryIdentity>, WeftonError> {
        let full = self.full(relative);
        if self.disk.linked(&full) {
            return Err(self.disk.refuse(&full));
        }
        Ok(full.exists().then(|| identity_of(&full)))
    }

    fn list(&self, relative: &Path) -> Result<Vec<PathBuf>, WeftonError> {
        let full = self.full(relative);
        if self.disk.linked(&full) {
            return Err(self.disk.refuse(&full));
        }
        let entries =
            std::fs::read_dir(&full).map_err(|e| err(ErrorCode::IoError, &e.to_string()))?;
        Ok(entries
            .map(|e| relative.join(e.expect("entry").file_name()))
            .collect())
    }

    fn read(&self, relative: &Path) -> Result<Vec<u8>, WeftonError> {
        let full = self.full(relative);
        if self.disk.linked(&full) {
            return Err(self.disk.refuse(&full));
        }
        std::fs::read(&full).map_err(|e| err(ErrorCode::IoError, &e.to_string()))
    }

    fn create_file(
        &self,
        relative: &Path,
        bytes: &[u8],
        _permissions: u32,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        let full = self.full(relative);
        if full.exists() {
            return Err(err(ErrorCode::Conflict, "exists"));
        }
        self.disk.write_op(&full, || std::fs::write(&full, bytes))?;
        Ok(Box::new(Entry {
            path: full,
            disk: self.disk.clone(),
        }))
    }

    fn create_directory(&self, relative: &Path) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        let full = self.full(relative);
        if self.disk.linked(&full) {
            return Err(self.disk.refuse(&full));
        }
        std::fs::create_dir(&full).map_err(|e| err(ErrorCode::IoError, &e.to_string()))?;
        self.disk.0.lock().unwrap().dirs.push(full.clone());
        Ok(Box::new(Entry {
            path: full,
            disk: self.disk.clone(),
        }))
    }

    fn acquire_owned(
        &self,
        relative: &Path,
        _expected: &EntryIdentity,
        _ownership_ref: &str,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        let full = self.full(relative);
        if self.disk.linked(&full) {
            return Err(self.disk.refuse(&full));
        }
        if !full.exists() {
            return Err(err(ErrorCode::NotFound, "missing"));
        }
        Ok(Box::new(Entry {
            path: full,
            disk: self.disk.clone(),
        }))
    }

    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

struct Entry {
    path: PathBuf,
    disk: Disk,
}

impl wefton_state_ports::filesystem::RenameDestination for Entry {}

impl OwnedEntry for Entry {
    fn identity(&self) -> EntryIdentity {
        identity_of(&self.path)
    }

    fn write(&mut self, bytes: &[u8], _permissions: u32) -> Result<(), WeftonError> {
        let path = self.path.clone();
        self.disk.write_op(&path, || std::fs::write(&path, bytes))
    }

    fn rename(
        &mut self,
        _destination: &mut dyn wefton_state_ports::filesystem::RenameDestination,
    ) -> Result<(), WeftonError> {
        Err(err(
            ErrorCode::Unsupported,
            "rename is not used by these rows",
        ))
    }

    fn remove(self: Box<Self>) -> Result<(), WeftonError> {
        if self.disk.linked(&self.path) {
            return Err(self.disk.refuse(&self.path));
        }
        self.disk.0.lock().unwrap().removes += 1;
        let result = if self.path.is_dir() {
            std::fs::remove_dir(&self.path)
        } else {
            std::fs::remove_file(&self.path)
        };
        result.map_err(|e| err(ErrorCode::IoError, &e.to_string()))
    }
}

type Spawns = Arc<Mutex<Vec<(String, Vec<String>)>>>;

#[derive(Clone)]
pub(crate) struct Proc {
    route: Route,
    spawns: Spawns,
    replies: Arc<Mutex<BTreeMap<String, Reply>>>,
}

impl Proc {
    pub(crate) fn new(route: impl Fn(&str, &[String]) -> Reply + Send + Sync + 'static) -> Proc {
        Proc {
            route: Arc::new(route),
            spawns: Arc::default(),
            replies: Arc::default(),
        }
    }

    pub(crate) fn spawns(&self) -> Vec<(String, Vec<String>)> {
        self.spawns.lock().unwrap().clone()
    }
}

fn tree(id: &str) -> ProcessTreeIdentity {
    ProcessTreeIdentity {
        interface_revision: "r1".to_string(),
        schema_version: 1,
        request_id: "req".to_string(),
        scope: PlatformScope {
            os: "windows".into(),
            user_identity: "user".into(),
            data_dir_identity: "data".into(),
            project_id: None,
        },
        reason_code: "setup".to_string(),
        tree_id: id.to_string(),
        work_identity_ref: "work".to_string(),
        owner_epoch: 1,
        boot_identity: "boot".to_string(),
        root_pid: 1,
        root_start_identity: "start".to_string(),
        supervision_ref: "sup".to_string(),
        supervision_mechanism: SupervisionMechanism::Job,
        assignment_status: AssignmentStatus::Verified,
        mechanism_evidence_ref: "evidence".to_string(),
        lifecycle_claim_ref: "claim".to_string(),
        backend_invocation_id: "invoke".to_string(),
        launch_version_ref: "launch".to_string(),
        created_at: UNIX_EPOCH,
        last_verified_at: UNIX_EPOCH,
    }
}

impl ProcessPort for Proc {
    fn wait_exit(
        &self,
        tree: &ProcessTreeIdentity,
        _deadline: &PlatformDeadline,
    ) -> Result<Option<ChildExit>, WeftonError> {
        match self.replies.lock().unwrap().get(&tree.tree_id) {
            Some(Reply::Exit(code, _)) => Ok(Some(ChildExit {
                exit_code: Some(*code),
                signal: None,
            })),
            _ => Ok(None),
        }
    }

    fn spawn_detached(
        &self,
        _request: &ProcessSpawnRequest,
    ) -> Result<ProcessTreeIdentity, WeftonError> {
        Err(err(
            ErrorCode::Unsupported,
            "spawn_detached is not used by these rows",
        ))
    }

    fn spawn(&self, request: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        self.spawns
            .lock()
            .unwrap()
            .push((request.command.clone(), request.argv.clone()));
        let reply = (self.route)(&request.command, &request.argv);

        if !matches!(reply, Reply::Exit(..)) {
            return Err(err(ErrorCode::IoError, "spawn failed"));
        }
        let id = format!("tree-{}", self.spawns.lock().unwrap().len());
        let text = match &reply {
            Reply::Exit(_, text) => text.clone(),
            _ => String::new(),
        };
        self.replies.lock().unwrap().insert(id.clone(), reply);
        Ok(ChildHandle {
            tree: tree(&id),
            stdin: Box::new(std::io::sink()),
            stdout: Box::new(Cursor::new(text.into_bytes())),
            stderr: Box::new(Cursor::new(Vec::new())),
        })
    }

    fn check_fresh_identity(
        &self,
        _request: &TreeLivenessRequest,
    ) -> Result<TreeLivenessResult, WeftonError> {
        Err(err(
            ErrorCode::Unsupported,
            "liveness is not used by these rows",
        ))
    }

    fn sample_activity(
        &self,
        _tree: &ProcessTreeIdentity,
    ) -> Result<ProcessActivitySample, WeftonError> {
        Err(err(
            ErrorCode::Unsupported,
            "activity is not used by these rows",
        ))
    }

    fn close_tree(&self, request: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> {
        let reply = self
            .replies
            .lock()
            .unwrap()
            .get(&request.tree.tree_id)
            .cloned()
            .unwrap_or(Reply::Timeout);
        let exit_code = match (matches!(request.mode, TreeCloseMode::Cancel), reply) {
            (false, Reply::Exit(code, _)) => Some(code),
            _ => None,
        };
        Ok(TreeCloseResult {
            interface_revision: "r1".to_string(),
            schema_version: 1,
            request_id: request.request_id.clone(),
            scope: PlatformScope {
                os: "windows".into(),
                user_identity: "user".into(),
                data_dir_identity: "data".into(),
                project_id: None,
            },
            reason_code: "setup".to_string(),
            status: TreeCloseStatus::VerifiedDead,
            tree_id: request.tree.tree_id.clone(),
            verified_scopes: Vec::new(),
            unconfirmed_scopes: Vec::new(),
            exit_code,
            signal: None,
            pending_operation_id: None,
        })
    }
}

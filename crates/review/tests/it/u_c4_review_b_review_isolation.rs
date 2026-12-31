use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

use wefton_contracts::platform_records::{
    BackendIntegrationIdentity, BackendProbeRequest, BackendProbeResult, BackendProbeStatus,
    BackendSpawnRequest, BoundedExecRequest, EnforcementCapabilityEvidence,
    EnforcementCapabilityLevel, InteractiveSessionStatus, NetworkApplyRequest, PlatformScope,
};
use wefton_execution_ports::isolation_backend::{
    BoundedExecResult, IsolationBackend, NetworkApplyResult,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_review::review_isolation::{
    IsolationContext, ReviewIsolation, ReviewIsolationChecks, assert_no_review_mounts,
    assert_review_copy_isolation, assert_review_removal_isolation, capture_review_isolation,
    parse_mount_rows, review_isolation_checks,
};
use wefton_state_ports::filesystem::{
    AcquisitionRequest, EntryIdentity, EntryKind, FilesystemBoundary, FilesystemPort, LeaseOptions,
    OwnedEntry, PinnedEntry,
};

fn unused_port_method() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "not used".to_string(),
        details: BTreeMap::new(),
    }
}

#[derive(Clone)]
struct Node {
    kind: EntryKind,
    device: u64,
    inode: u64,
    children: BTreeMap<String, PathBuf>,
    symlink_escape: bool,
    link_target: Option<PathBuf>,
    value: Option<&'static str>,
}

struct FakeFs {
    nodes: Mutex<BTreeMap<PathBuf, Node>>,
    next_inode: Mutex<u64>,
}

impl FakeFs {
    fn new() -> Self {
        Self {
            nodes: Mutex::new(BTreeMap::new()),
            next_inode: Mutex::new(10),
        }
    }

    fn mkdir(&self, path: &Path) {
        let mut inode_guard = self.next_inode.lock().unwrap();
        *inode_guard += 1;
        let inode = *inode_guard;
        drop(inode_guard);
        let mut nodes = self.nodes.lock().unwrap_or_else(|error| error.into_inner());
        nodes.insert(
            path.to_path_buf(),
            Node {
                kind: EntryKind::Directory,
                device: 1,
                inode,
                children: BTreeMap::new(),
                symlink_escape: false,
                link_target: None,
                value: None,
            },
        );
        if let Some(parent) = path.parent()
            && let Some(parent_node) = nodes.get_mut(parent)
            && let Some(name) = path.file_name().and_then(|value| value.to_str())
        {
            parent_node
                .children
                .insert(name.to_string(), path.to_path_buf());
        }
    }

    fn file(&self, path: &Path, device: u64, inode: u64) {
        let mut nodes = self.nodes.lock().unwrap_or_else(|error| error.into_inner());
        nodes.insert(
            path.to_path_buf(),
            Node {
                kind: EntryKind::File,
                device,
                inode,
                children: BTreeMap::new(),
                symlink_escape: false,
                link_target: None,
                value: Some("worker"),
            },
        );
        if let Some(parent) = path.parent()
            && let Some(parent_node) = nodes.get_mut(parent)
            && let Some(name) = path.file_name().and_then(|value| value.to_str())
        {
            parent_node
                .children
                .insert(name.to_string(), path.to_path_buf());
        }
    }

    fn symlink(&self, path: &Path, target: &Path, escape: bool) {
        let target_identity = if escape {
            None
        } else {
            self.identity_at(target)
        };
        let mut inode_guard = self.next_inode.lock().unwrap();
        *inode_guard += 1;
        let inode = *inode_guard;
        drop(inode_guard);
        let mut nodes = self.nodes.lock().unwrap_or_else(|error| error.into_inner());
        nodes.insert(
            path.to_path_buf(),
            Node {
                kind: EntryKind::Directory,
                device: target_identity
                    .as_ref()
                    .map_or(1, |identity| identity.device),
                inode: target_identity
                    .as_ref()
                    .map_or(inode, |identity| identity.inode),
                children: BTreeMap::new(),
                symlink_escape: escape,
                link_target: Some(target.to_path_buf()),
                value: None,
            },
        );
        if let Some(parent) = path.parent()
            && let Some(parent_node) = nodes.get_mut(parent)
            && let Some(name) = path.file_name().and_then(|value| value.to_str())
        {
            parent_node
                .children
                .insert(name.to_string(), path.to_path_buf());
        }
    }

    fn link_target(&self, path: &Path) -> Option<PathBuf> {
        self.nodes
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(path)?
            .link_target
            .clone()
    }

    fn file_value(&self, path: &Path) -> Option<&'static str> {
        self.nodes
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(path)
            .and_then(|node| node.value)
    }

    fn replace_identity(&self, path: &Path, device: u64, inode: u64) {
        let mut nodes = self.nodes.lock().unwrap_or_else(|error| error.into_inner());
        if let Some(node) = nodes.get_mut(path) {
            node.device = device;
            node.inode = inode;
        }
    }

    fn identity_at(&self, path: &Path) -> Option<EntryIdentity> {
        let nodes = self.nodes.lock().unwrap_or_else(|error| error.into_inner());
        nodes.get(path).map(|node| EntryIdentity {
            device: node.device,
            inode: node.inode,
            birth_time: UNIX_EPOCH,
            kind: node.kind.clone(),
        })
    }
}

struct FakePinned {
    path: PathBuf,
    fs: Arc<FakeFs>,
}

impl PinnedEntry for FakePinned {
    fn identity(&self) -> Option<EntryIdentity> {
        let nodes = self
            .fs
            .nodes
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let node = nodes.get(&self.path)?;
        if node.symlink_escape {
            return None;
        }
        Some(EntryIdentity {
            device: node.device,
            inode: node.inode,
            birth_time: UNIX_EPOCH,
            kind: node.kind.clone(),
        })
    }

    fn check(&self) -> Result<(), WeftonError> {
        Ok(())
    }

    fn check_parents(&self) -> Result<(), WeftonError> {
        Ok(())
    }

    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

struct FakeBoundary {
    root: PathBuf,
    fs: Arc<FakeFs>,
}

impl FilesystemBoundary for FakeBoundary {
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
        self.fs.identity_at(&self.root).unwrap_or(EntryIdentity {
            device: 1,
            inode: 1,
            birth_time: UNIX_EPOCH,
            kind: EntryKind::Directory,
        })
    }

    fn validate_for_launch(&self) -> Result<(), WeftonError> {
        Ok(())
    }

    fn lease(
        &self,
        _relative: &Path,
        _options: &LeaseOptions,
    ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "not used".to_string(),
            details: BTreeMap::new(),
        })
    }

    fn stat(&self, relative: &Path) -> Result<Option<EntryIdentity>, WeftonError> {
        Ok(self.fs.identity_at(&self.root.join(relative)))
    }

    fn list(&self, relative: &Path) -> Result<Vec<PathBuf>, WeftonError> {
        let nodes = self
            .fs
            .nodes
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let path = self.root.join(relative);
        let Some(node) = nodes.get(&path) else {
            return Ok(Vec::new());
        };
        Ok(node.children.keys().map(PathBuf::from).collect())
    }

    fn read(&self, _relative: &Path) -> Result<Vec<u8>, WeftonError> {
        Ok(Vec::new())
    }

    fn create_file(
        &self,
        _relative: &Path,
        _bytes: &[u8],
        _permissions: u32,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "not used".to_string(),
            details: BTreeMap::new(),
        })
    }

    fn create_directory(&self, _relative: &Path) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "not used".to_string(),
            details: BTreeMap::new(),
        })
    }

    fn read_link(&self, _relative: &Path) -> Result<Option<PathBuf>, WeftonError> {
        Err(unused_port_method())
    }

    fn create_symlink(
        &self,
        _relative: &Path,
        _target: &Path,
        _directory: bool,
    ) -> Result<(), WeftonError> {
        Err(unused_port_method())
    }

    fn remove_link(&self, _relative: &Path) -> Result<(), WeftonError> {
        Err(unused_port_method())
    }

    fn remove_tree(&self, _relative: &Path) -> Result<(), WeftonError> {
        Err(unused_port_method())
    }

    fn acquire_owned(
        &self,
        _relative: &Path,
        _expected: &EntryIdentity,
        _ownership_ref: &str,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "not used".to_string(),
            details: BTreeMap::new(),
        })
    }

    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

struct FakeFilesystemPort {
    fs: Arc<FakeFs>,
}

impl FilesystemPort for FakeFilesystemPort {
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
        Err(unused_port_method())
    }

    fn real_path(&self, _path: &Path) -> Result<PathBuf, WeftonError> {
        Err(unused_port_method())
    }

    fn readable_dir(&self, _path: &Path) -> Result<bool, WeftonError> {
        Err(unused_port_method())
    }

    fn checked_path(
        &self,
        path: &Path,
        _allow_missing: bool,
    ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        let nodes = self
            .fs
            .nodes
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let Some(node) = nodes.get(path) else {
            return Err(WeftonError {
                code: ErrorCode::NotFound,
                message: "missing".to_string(),
                details: BTreeMap::new(),
            });
        };
        if node.symlink_escape {
            let mut details = BTreeMap::new();
            details.insert(
                "reason".to_string(),
                JsonValue::String("symlink_escape".to_string()),
            );
            return Err(WeftonError {
                code: ErrorCode::Forbidden,
                message: "EUNSAFE".to_string(),
                details,
            });
        }
        Ok(Box::new(FakePinned {
            path: path.to_path_buf(),
            fs: self.fs.clone(),
        }))
    }

    fn acquire(
        &self,
        request: &AcquisitionRequest,
    ) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
        Ok(Box::new(FakeBoundary {
            root: request.registered_source.clone(),
            fs: self.fs.clone(),
        }))
    }
}

struct FakeBackend {
    mount: Mutex<String>,
    supported: bool,
    omit_capability: Mutex<bool>,
    probe_error: Mutex<bool>,
    capability_level: Mutex<EnforcementCapabilityLevel>,
}

impl FakeBackend {
    fn new(mount: &str, supported: bool) -> Self {
        Self {
            mount: Mutex::new(mount.to_string()),
            supported,
            omit_capability: Mutex::new(false),
            probe_error: Mutex::new(false),
            capability_level: Mutex::new(EnforcementCapabilityLevel::Native),
        }
    }

    fn set_mount(&self, mount: &str) {
        *self.mount.lock().unwrap() = mount.to_string();
    }
}

impl IsolationBackend for FakeBackend {
    fn run_check(
        &self,
        _: &wefton_execution_ports::isolation_backend::CheckExecutionRequest,
        _: &dyn wefton_execution_ports::clock::ClockPort,
        _: &dyn Fn() -> Result<bool, wefton_foundation::core_error::WeftonError>,
        _: &mut wefton_execution_ports::isolation_backend::CheckOutputCallback<'_>,
    ) -> Result<
        wefton_execution_ports::isolation_backend::CheckExecutionResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "sandboxed verification requires a disposable copy".to_string(),
            details: std::collections::BTreeMap::from([(
                "reason".to_string(),
                wefton_foundation::core_error::JsonValue::String("sandbox_unavailable".to_string()),
            )]),
        })
    }
    fn engine_command(
        &self,
        _argv: &[String],
        _timeout: std::time::Duration,
    ) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> {
        Err(unused_port_method())
    }

    fn probe(&self, _request: &BackendProbeRequest) -> Result<BackendProbeResult, WeftonError> {
        if *self.probe_error.lock().unwrap() {
            return Err(WeftonError {
                code: ErrorCode::IoError,
                message: "probe failed".into(),
                details: BTreeMap::new(),
            });
        }
        if !self.supported {
            return Ok(BackendProbeResult {
                interface_revision: "IF-test".to_string(),
                schema_version: 1,
                request_id: "probe".to_string(),
                scope: PlatformScope {
                    os: "linux".to_string(),
                    user_identity: "u".to_string(),
                    data_dir_identity: "d".to_string(),
                    project_id: None,
                },
                reason_code: "review.mountinfo".to_string(),
                status: BackendProbeStatus::Unsupported,
                backend_id: "fake".to_string(),
                observed_integration: None,
                os_version: None,
                interactive_session: InteractiveSessionStatus::Present,
                capabilities: Vec::new(),
                observed_at: UNIX_EPOCH,
                fix_keys: Vec::new(),
            });
        }
        let mount = self.mount.lock().unwrap().clone();
        Ok(BackendProbeResult {
            interface_revision: "IF-test".to_string(),
            schema_version: 1,
            request_id: "probe".to_string(),
            scope: PlatformScope {
                os: "linux".to_string(),
                user_identity: "u".to_string(),
                data_dir_identity: "d".to_string(),
                project_id: None,
            },
            reason_code: "review.mountinfo".to_string(),
            status: BackendProbeStatus::Supported,
            backend_id: "fake".to_string(),
            observed_integration: Some(BackendIntegrationIdentity {
                backend_id: "fake".to_string(),
                sdk_or_helper_version: "1".to_string(),
                policy_contract_version: "1".to_string(),
            }),
            os_version: None,
            interactive_session: InteractiveSessionStatus::Present,
            capabilities: if *self.omit_capability.lock().unwrap() {
                Vec::new()
            } else {
                vec![EnforcementCapabilityEvidence {
                    name: "host.mountinfo".to_string(),
                    level: self.capability_level.lock().unwrap().clone(),
                    evidence_ref: mount,
                    preserved_gpu_semantics: Vec::new(),
                }]
            },
            observed_at: UNIX_EPOCH,
            fix_keys: Vec::new(),
        })
    }

    fn spawn(
        &self,
        _request: &BackendSpawnRequest,
    ) -> wefton_contracts::platform_records::BackendLaunchResult {
        wefton_contracts::platform_records::BackendLaunchResult::Refused(Box::new(
            wefton_contracts::platform_records::PlatformError {
                interface_revision: "IF-test".to_string(),
                schema_version: 1,
                request_id: "spawn".to_string(),
                scope: PlatformScope {
                    os: "linux".to_string(),
                    user_identity: "u".to_string(),
                    data_dir_identity: "d".to_string(),
                    project_id: None,
                },
                class: wefton_contracts::platform_records::PlatformErrorClass::Unsupported,
                reason_code: "unused".to_string(),
                retryable: false,
                phase: "spawn".to_string(),
                deadline_exceeded: false,
                owned_identity: None,
                message_key: "unused".to_string(),
                message_args: BTreeMap::new(),
                remedy_key: "none".to_string(),
            },
        ))
    }

    fn network_apply(
        &self,
        _request: &NetworkApplyRequest,
    ) -> Result<NetworkApplyResult, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unused".to_string(),
            details: BTreeMap::new(),
        })
    }

    fn exec_bounded(
        &self,
        _request: &BoundedExecRequest,
    ) -> Result<BoundedExecResult, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unused".to_string(),
            details: BTreeMap::new(),
        })
    }
}

struct Fixture {
    checks: ReviewIsolationChecks,
    context: IsolationContext,
    isolation: ReviewIsolation,
    fs: Arc<FakeFs>,
    backend: Arc<FakeBackend>,
    worker: PathBuf,
}

fn mount_base() -> String {
    "1 2 3:4 / / rw,relatime shared:1 - ext4 /dev/sda rw".to_string()
}

fn layout(fs: &FakeFs) -> (IsolationContext, PathBuf) {
    let data = PathBuf::from("/data");
    let worker = data.join("worker");
    let copies = data.join("review-copies");
    let root_dir = copies.join("isolated-review-copy");
    let copy_dir = root_dir.join("work").join("files");
    let tmp_dir = root_dir.join("scratch").join("files");
    let copy_parent = copy_dir.parent().expect("copy parent").to_path_buf();
    let tmp_parent = tmp_dir.parent().expect("tmp parent").to_path_buf();
    for path in [
        &data,
        &worker,
        &copies,
        &root_dir,
        &root_dir.join("work"),
        &copy_parent,
        &copy_dir,
        &root_dir.join("scratch"),
        &tmp_parent,
        &tmp_dir,
    ] {
        fs.mkdir(path);
    }
    fs.file(&worker.join("result"), 1, 1);
    fs.file(&copy_dir.join("result"), 2, 2);
    let context = IsolationContext {
        data_dir: data,
        root_dir: root_dir.clone(),
        copy_dir: copy_dir.clone(),
        tmp_dir: tmp_dir.clone(),
        worktree: worker.clone(),
    };
    (context, worker)
}

fn fresh_fixture(mount: &str) -> Fixture {
    let fs = Arc::new(FakeFs::new());
    let (context, worker) = layout(&fs);
    let backend = Arc::new(FakeBackend::new(mount, true));
    let checks = review_isolation_checks(
        Arc::new(FakeFilesystemPort { fs: fs.clone() }),
        backend.clone(),
    );
    let isolation = capture_review_isolation(&checks, &context).expect("capture");
    Fixture {
        checks,
        context,
        isolation,
        fs,
        backend,
        worker,
    }
}

#[test]
fn g2_review_isolation_swap() {
    let fixture = fresh_fixture(&mount_base());
    fixture
        .fs
        .symlink(&fixture.context.tmp_dir, &fixture.worker, false);
    assert_eq!(
        fixture.fs.link_target(&fixture.context.tmp_dir),
        Some(fixture.worker.clone())
    );
    let err = assert_review_copy_isolation(&fixture.checks, &fixture.context, &fixture.isolation)
        .expect_err("swap tmp");
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert!(
        err.message
            .contains("review directory or parent was replaced")
    );
}

#[test]
fn r6_review_isolation_swap_tmp() {
    let fixture = fresh_fixture(&mount_base());
    let original_value = fixture.fs.file_value(&fixture.worker.join("result"));
    assert_eq!(original_value, Some("worker"));
    let worker_id = fixture.fs.identity_at(&fixture.worker).expect("worker");
    fixture
        .fs
        .symlink(&fixture.context.tmp_dir, &fixture.worker, false);
    assert_eq!(
        fixture.fs.link_target(&fixture.context.tmp_dir),
        Some(fixture.worker.clone())
    );
    let err = assert_review_copy_isolation(&fixture.checks, &fixture.context, &fixture.isolation)
        .expect_err("tmp swap");
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert!(
        err.message
            .contains("review directory or parent was replaced")
    );
    assert_eq!(
        fixture.fs.identity_at(&fixture.worker).unwrap().inode,
        worker_id.inode
    );
    assert_eq!(
        fixture.fs.file_value(&fixture.worker.join("result")),
        original_value
    );
}

#[test]
fn r6_review_isolation_swap_copy() {
    let fixture = fresh_fixture(&mount_base());
    fixture
        .fs
        .symlink(&fixture.context.copy_dir, &fixture.worker, false);
    assert_eq!(
        fixture.fs.link_target(&fixture.context.copy_dir),
        Some(fixture.worker.clone())
    );
    let err = assert_review_copy_isolation(&fixture.checks, &fixture.context, &fixture.isolation)
        .expect_err("copy swap");
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert!(
        err.message
            .contains("review directory or parent was replaced")
    );
}

#[test]
fn r6_review_isolation_separate_parents() {
    let fixture = fresh_fixture(&mount_base());
    let copy_parent = fixture.context.copy_dir.parent().expect("copy parent");
    let tmp_parent = fixture.context.tmp_dir.parent().expect("tmp parent");
    assert_ne!(copy_parent, tmp_parent);
    assert_ne!(copy_parent, fixture.context.copy_dir);
    assert!(!path_starts_with(
        &fixture.context.tmp_dir,
        &fixture.context.copy_dir
    ));
    assert!(!path_starts_with(
        &fixture.context.copy_dir,
        &fixture.context.tmp_dir
    ));
    assert_eq!(fixture.isolation.directories.len(), 6);
    let saved_copy_parent = &fixture.isolation.directories[2];
    let saved_tmp_parent = &fixture.isolation.directories[3];
    assert_eq!(saved_copy_parent.path.as_path(), copy_parent);
    assert_eq!(saved_tmp_parent.path.as_path(), tmp_parent);
    assert_ne!(saved_copy_parent.path, saved_tmp_parent.path);
    assert_ne!(saved_copy_parent.identity, saved_tmp_parent.identity);
    assert!(!saved_copy_parent.path.starts_with(&saved_tmp_parent.path));
    assert!(!saved_tmp_parent.path.starts_with(&saved_copy_parent.path));
    for (index, path) in [
        (2, copy_parent),
        (3, tmp_parent),
        (4, fixture.context.copy_dir.as_path()),
        (5, fixture.context.tmp_dir.as_path()),
    ] {
        assert_eq!(fixture.isolation.directories[index].path.as_path(), path);
        assert_eq!(
            Some(fixture.isolation.directories[index].identity.clone()),
            fixture.fs.identity_at(path)
        );
    }
    assert_eq!(fixture.isolation.source, fixture.worker);
    assert_eq!(
        Some(fixture.isolation.source_identity.clone()),
        fixture.fs.identity_at(&fixture.worker)
    );
    let expected_mount = wefton_review::review_isolation::MountCoordinate {
        device: "3:4".into(),
        path: fixture
            .context
            .root_dir
            .to_string_lossy()
            .replace('\\', "/"),
    };
    assert_eq!(fixture.isolation.mount, Some(expected_mount));
}

#[test]
fn r6_review_isolation_inside_copy_link() {
    let fixture = fresh_fixture(&mount_base());
    let escape = fixture.context.copy_dir.join("escape");
    fixture.fs.symlink(&escape, &fixture.worker, true);
    let err = assert_review_copy_isolation(&fixture.checks, &fixture.context, &fixture.isolation)
        .expect_err("copy link");
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert!(err.message.contains("symlink escapes"));
}

#[test]
fn r6_review_isolation_inside_tmp_link() {
    let fixture = fresh_fixture(&mount_base());
    let escape = fixture.context.tmp_dir.join("escape");
    fixture.fs.symlink(&escape, &fixture.worker, true);
    let err = assert_review_copy_isolation(&fixture.checks, &fixture.context, &fixture.isolation)
        .expect_err("tmp link");
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert!(err.message.contains("symlink escapes"));
}

#[test]
fn r6_review_isolation_worker_hardlink() {
    let fixture = fresh_fixture(&mount_base());
    let worker = fixture
        .fs
        .identity_at(&fixture.worker.join("result"))
        .unwrap();
    fixture.fs.file(
        &fixture.context.copy_dir.join("shared"),
        worker.device,
        worker.inode,
    );
    let err = assert_review_copy_isolation(&fixture.checks, &fixture.context, &fixture.isolation)
        .expect_err("worker hardlink");
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert!(err.message.contains("hardlink aliases"));
    let local_fixture = fresh_fixture(&mount_base());
    let original_value = local_fixture
        .fs
        .file_value(&local_fixture.worker.join("result"));
    assert_eq!(original_value, Some("worker"));
    let copy_inode = local_fixture
        .fs
        .identity_at(&local_fixture.context.copy_dir.join("result"))
        .unwrap();
    local_fixture.fs.file(
        &local_fixture.context.tmp_dir.join("local"),
        copy_inode.device,
        copy_inode.inode,
    );
    assert_eq!(
        assert_review_copy_isolation(
            &local_fixture.checks,
            &local_fixture.context,
            &local_fixture.isolation
        ),
        Ok(())
    );
    assert_eq!(
        local_fixture
            .fs
            .file_value(&local_fixture.worker.join("result")),
        original_value
    );
}

#[test]
fn r6_review_isolation_replaced_parent() {
    let fixture = fresh_fixture(&mount_base());
    let parent = fixture
        .context
        .tmp_dir
        .parent()
        .expect("parent")
        .to_path_buf();
    fixture.fs.replace_identity(&parent, 9, 9);
    let err = assert_review_copy_isolation(&fixture.checks, &fixture.context, &fixture.isolation)
        .expect_err("replaced parent");
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert!(err.message.contains("directory or parent was replaced"));
}

#[test]
fn r6_review_isolation_outside_layout() {
    let fixture = fresh_fixture(&mount_base());
    let mut bad = fixture.context.clone();
    bad.tmp_dir = fixture.worker.clone();
    let err = assert_review_copy_isolation(&fixture.checks, &bad, &fixture.isolation)
        .expect_err("outside layout");
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert!(err.message.contains("untrusted review layout"));
}

#[test]
fn r6_review_isolation_nested_mount() {
    let fixture = fresh_fixture(&mount_base());
    let nested = format!(
        "{}\n2 1 8:1 {} {} rw - ext4 disk rw",
        mount_base(),
        fixture.worker.display(),
        fixture.context.root_dir.display()
    );
    fixture.backend.set_mount(&nested);
    let err = assert_review_copy_isolation(&fixture.checks, &fixture.context, &fixture.isolation)
        .expect_err("nested mount");
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert!(err.message.contains("mount inside"));
    let err2 =
        assert_no_review_mounts(&fixture.checks, &fixture.context.root_dir).expect_err("nested");
    assert_eq!(err2.code, ErrorCode::Forbidden);
    assert!(err2.message.contains("mount inside"));

    let alias = fresh_fixture(&mount_base());
    let table = format!(
        "{}\n2 1 3:4 {} {} rw - ext4 disk rw",
        mount_base(),
        alias.worker.display(),
        alias.context.root_dir.parent().expect("parent").display()
    );
    alias.backend.set_mount(&table);
    let alias_error = assert_review_copy_isolation(&alias.checks, &alias.context, &alias.isolation)
        .expect_err("worker mount alias");
    assert_eq!(alias_error.code, ErrorCode::Forbidden);
    assert!(alias_error.message.contains("aliases the worker tree"));
}

#[test]
fn r6_review_isolation_stacked_mount() {
    let fixture = fresh_fixture(&mount_base());
    let ancestor = fixture
        .context
        .root_dir
        .parent()
        .expect("ancestor")
        .display()
        .to_string();
    let table = format!(
        "{}\n2 1 8:1 /unrelated {ancestor} rw - ext4 disk rw\n3 1 8:1 {} {ancestor} rw - ext4 disk rw",
        mount_base(),
        fixture.worker.display(),
    );
    fixture.backend.set_mount(&table);
    let err = assert_review_copy_isolation(&fixture.checks, &fixture.context, &fixture.isolation)
        .expect_err("stacked");
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert!(err.message.contains("ambiguous stacked"));
}

#[test]
fn r6_review_isolation_changed_mount() {
    let fixture = fresh_fixture(&mount_base());
    let changed = format!(
        "{}\n2 1 8:1 {} {} rw - ext4 disk rw",
        mount_base(),
        fixture.worker.display(),
        fixture.context.root_dir.parent().expect("parent").display()
    );
    fixture.backend.set_mount(&changed);
    let err =
        assert_review_removal_isolation(&fixture.checks, &fixture.context, &fixture.isolation)
            .expect_err("changed mount");
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert!(err.message.contains("cleanup ancestor mount changed"));
}

#[test]
fn r6_review_isolation_no_proc() {
    let fs = Arc::new(FakeFs::new());
    let (context, _worker) = layout(&fs);
    let backend = Arc::new(FakeBackend::new(&mount_base(), false));
    let checks = review_isolation_checks(Arc::new(FakeFilesystemPort { fs }), backend);
    let err = capture_review_isolation(&checks, &context).expect_err("no proc");
    assert_eq!(err.code, ErrorCode::Unsupported);
    assert_eq!(
        err.details.get("reason"),
        Some(&JsonValue::String("mountinfo_unavailable".into()))
    );
}

#[test]
fn g8_review_isolation_escaped_space() {
    let fixture = fresh_fixture(&mount_base());
    let mount_point = format!("{}/review\\040space", fixture.context.root_dir.display());
    let nested = format!(
        "{}\n2 1 8:1 / {mount_point} rw - ext4 disk rw",
        mount_base()
    );
    let rows = parse_mount_rows(&nested).expect("parse");
    assert!(rows[1].path.contains("review space"));
    fixture.backend.set_mount(&nested);
    let err = assert_no_review_mounts(&fixture.checks, &fixture.context.root_dir)
        .expect_err("escaped nested");
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert!(err.message.contains("mount inside"));
}

#[test]
fn r6_review_isolation_escaped_cjk() {
    let fs = Arc::new(FakeFs::new());
    let (context, _worker) = layout(&fs);
    let mount_point = format!("{}/资料\\040目录", context.root_dir.display());
    let table = format!(
        "{}\n2 1 8:1 / {mount_point}/leaf rw - ext4 disk rw",
        mount_base()
    );
    let rows = parse_mount_rows(&table).expect("parse");
    assert_eq!(
        rows[1].path,
        format!("{}/资料 目录/leaf", context.root_dir.display())
    );
    let backend = Arc::new(FakeBackend::new(&table, true));
    let checks = review_isolation_checks(Arc::new(FakeFilesystemPort { fs }), backend);
    let err = assert_no_review_mounts(&checks, &context.root_dir).expect_err("cjk nested");
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert!(err.message.contains("mount inside"));
}

#[test]
fn g8_review_isolation_cjk_nested() {
    let fs = Arc::new(FakeFs::new());
    let (context, _worker) = layout(&fs);
    let nested_path = format!("{}/資料/子目录", context.root_dir.display());
    let table = format!(
        "{}\n2 1 8:1 / {nested_path}/nested rw - ext4 disk rw",
        mount_base()
    );
    let backend = Arc::new(FakeBackend::new(&table, true));
    let checks = review_isolation_checks(Arc::new(FakeFilesystemPort { fs }), backend);
    let err = assert_no_review_mounts(&checks, &context.root_dir).expect_err("cjk mount");
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert!(err.message.contains("mount inside"));
}

#[test]
fn g8_review_isolation_space_stacked() {
    let fs = Arc::new(FakeFs::new());
    let (context, _worker) = layout(&fs);
    let ancestor = format!("{}/review\\040parents", context.data_dir.display());
    let table = format!(
        "{}\n2 1 8:1 /unrelated {ancestor} rw - ext4 disk rw\n3 1 8:1 / {ancestor} rw - ext4 disk rw",
        mount_base()
    );
    parse_mount_rows(&table).expect("parse space path");
    let backend = Arc::new(FakeBackend::new(&table, true));
    let checks = review_isolation_checks(Arc::new(FakeFilesystemPort { fs }), backend);
    let decoded = format!("{}/review parents", context.data_dir.display());
    let err = assert_no_review_mounts(&checks, Path::new(&decoded)).expect_err("stacked unsafe");
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert!(err.message.contains("ambiguous stacked"));
}

#[test]
fn e_parse_mount_empty() {
    let error = parse_mount_rows("").unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert!(error.message.contains("cannot validate host mount table"));
}

#[test]
fn e_parse_mount_whitespace_only() {
    let error = parse_mount_rows("  \n\t  ").unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert!(error.message.contains("cannot validate host mount table"));
}

#[test]
fn e_parse_kernel_escape_ok() {
    let nested = format!(
        "{}\n2 1 8:1 / /tmp/review\\040space rw - ext4 disk rw",
        mount_base()
    );
    let rows = parse_mount_rows(&nested).expect("parse escaped space");
    assert!(rows[1].path.contains("review space"));
}

#[test]
fn e_review_copy_isolation_valid_relaunch() {
    let fixture = fresh_fixture(&mount_base());
    let outcome =
        assert_review_copy_isolation(&fixture.checks, &fixture.context, &fixture.isolation);
    assert_eq!(outcome, Ok(()));
}

fn path_starts_with(path: &Path, prefix: &Path) -> bool {
    path.components()
        .zip(prefix.components())
        .all(|(left, right)| left == right)
        && path.components().count() >= prefix.components().count()
}

#[test]
fn e_review_removal_valid() {
    let fixture = fresh_fixture(&mount_base());
    assert_eq!(
        assert_review_removal_isolation(&fixture.checks, &fixture.context, &fixture.isolation),
        Ok(())
    );
}

#[test]
fn e_review_removal_replaced_envelope() {
    let fixture = fresh_fixture(&mount_base());
    fixture.fs.replace_identity(&fixture.context.root_dir, 7, 8);
    let error =
        assert_review_removal_isolation(&fixture.checks, &fixture.context, &fixture.isolation)
            .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert!(error.message.contains("cleanup envelope was replaced"));
}

#[test]
fn e_review_removal_missing_identities() {
    let fixture = fresh_fixture(&mount_base());
    let mut isolation = fixture.isolation.clone();
    isolation.directories.pop();
    let error =
        assert_review_removal_isolation(&fixture.checks, &fixture.context, &isolation).unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert!(
        error
            .message
            .contains("missing cleanup envelope identities")
    );
}

#[test]
fn accepts_linux_namespace_mounts_without_losing_the_mount_target() {
    let table = format!(
        "{}\n17 1 0:4 net:[4026531992] /run/netns/reviewer rw - nsfs nsfs rw",
        mount_base()
    );
    let rows = parse_mount_rows(&table).unwrap();
    let namespace = rows.last().unwrap();
    assert_eq!(namespace.root, "net:[4026531992]");
    assert_eq!(namespace.path, "/run/netns/reviewer");
}

#[test]
fn e_parse_invalid_mount_line() {
    for text in [
        "1 2 3:4",
        "1 - 3:4 / / rw extra extra extra extra",
        "1 2 invalid / / rw - ext4 disk rw",
        "1 2 3:4 relative / rw - ext4 disk rw",
    ] {
        let table = format!("{}\n{text}", mount_base());
        let error = parse_mount_rows(&table).unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert!(error.message.contains("cannot validate host mount table"));
    }
}

#[test]
fn e_missing_mount_capability_refused() {
    let fixture = fresh_fixture(&mount_base());
    *fixture.backend.omit_capability.lock().unwrap() = true;
    let error = capture_review_isolation(&fixture.checks, &fixture.context).unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("mountinfo_unavailable".into()))
    );
    let error = assert_review_copy_isolation(&fixture.checks, &fixture.context, &fixture.isolation)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
}

#[test]
fn e_empty_mount_evidence_refused() {
    let fixture = fresh_fixture(&mount_base());
    fixture.backend.set_mount("");
    let error = capture_review_isolation(&fixture.checks, &fixture.context).unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    let error = assert_no_review_mounts(&fixture.checks, &fixture.context.root_dir).unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    let error =
        assert_review_removal_isolation(&fixture.checks, &fixture.context, &fixture.isolation)
            .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
}

#[test]
fn e_malformed_mount_evidence_refused() {
    let fixture = fresh_fixture(&mount_base());
    fixture.backend.set_mount("bad mount row");
    let error = capture_review_isolation(&fixture.checks, &fixture.context).unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    let error = assert_review_copy_isolation(&fixture.checks, &fixture.context, &fixture.isolation)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    let error =
        assert_review_removal_isolation(&fixture.checks, &fixture.context, &fixture.isolation)
            .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
}

#[test]
fn e_probe_error_refused() {
    let fixture = fresh_fixture(&mount_base());
    *fixture.backend.probe_error.lock().unwrap() = true;
    let error = capture_review_isolation(&fixture.checks, &fixture.context).unwrap_err();
    assert_eq!(error.code, ErrorCode::IoError);
    let error = assert_review_copy_isolation(&fixture.checks, &fixture.context, &fixture.isolation)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::IoError);
}

#[test]
fn e_worker_mount_ambiguity_refused() {
    let fixture = fresh_fixture(&mount_base());
    let worker = fixture.worker.display();
    let table = format!(
        "{}\n2 1 3:4 /first {worker} rw - ext4 disk rw\n3 1 3:4 /second {worker} rw - ext4 disk rw",
        mount_base()
    );
    fixture.backend.set_mount(&table);
    let error = assert_review_copy_isolation(&fixture.checks, &fixture.context, &fixture.isolation)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert!(error.message.contains("ambiguous stacked mount sources"));
}

#[test]
fn e_ancestor_mount_alias_refused() {
    let fixture = fresh_fixture(&mount_base());
    let table = format!(
        "{}\n2 1 3:4 {} {} rw - ext4 disk rw",
        mount_base(),
        fixture.worker.display(),
        fixture.context.root_dir.parent().expect("parent").display()
    );
    fixture.backend.set_mount(&table);
    let error = assert_review_copy_isolation(&fixture.checks, &fixture.context, &fixture.isolation)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert!(error.message.contains("aliases the worker tree"));
}

#[test]
fn e_assert_no_review_mounts_valid() {
    let fixture = fresh_fixture(&mount_base());
    assert_eq!(
        assert_no_review_mounts(&fixture.checks, &fixture.context.root_dir),
        Ok(())
    );
}

#[test]
fn e_checks_constructor() {
    let fixture = fresh_fixture(&mount_base());
    assert_eq!(
        assert_no_review_mounts(&fixture.checks, &fixture.context.root_dir),
        Ok(())
    );
}

#[test]
fn e_unresolvable_review_paths_refused() {
    let fixture = fresh_fixture(&mount_base());
    for path in ["", " ", "0", "-1"] {
        let error = assert_no_review_mounts(&fixture.checks, Path::new(path)).unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert!(error.message.contains("cannot resolve host mount source"));
    }
}

#[test]
fn e_unverified_mount_capability_refused() {
    let fixture = fresh_fixture(&mount_base());
    *fixture.backend.capability_level.lock().unwrap() = EnforcementCapabilityLevel::Unverified;
    let error = capture_review_isolation(&fixture.checks, &fixture.context).unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    let error = assert_review_copy_isolation(&fixture.checks, &fixture.context, &fixture.isolation)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
}

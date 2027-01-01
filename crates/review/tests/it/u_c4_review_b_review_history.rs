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
use wefton_review::review_history::{
    ContentRule, reconstruction_git_timeout_ms, reconstruction_output_cap_bytes, review_history,
    reviewed_content,
};
use wefton_state_ports::filesystem::{
    AcquisitionRequest, EntryIdentity, EntryKind, FilesystemBoundary, FilesystemPort, LeaseOptions,
    OwnedEntry, PinnedEntry,
};

fn err(code: ErrorCode, message: &str) -> WeftonError {
    wefton_error(code, message, &BTreeMap::new(), &held_value_registry())
}

fn identity_of(path: &Path) -> EntryIdentity {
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

struct Pin {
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

struct Boundary {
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
        std::fs::read(self.root.join(relative)).map_err(|e| err(ErrorCode::IoError, &e.to_string()))
    }

    fn read_bounded(&self, relative: &Path, max_bytes: usize) -> Result<Vec<u8>, WeftonError> {
        use std::io::Read;
        let file = std::fs::File::open(self.root.join(relative)).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => err(ErrorCode::NotFound, &e.to_string()),
            _ => err(ErrorCode::IoError, &e.to_string()),
        })?;
        let mut out = Vec::new();
        file.take(max_bytes as u64)
            .read_to_end(&mut out)
            .map_err(|e| err(ErrorCode::IoError, &e.to_string()))?;
        Ok(out)
    }

    fn list_entries(
        &self,
        relative: &Path,
    ) -> Result<Vec<wefton_state_ports::filesystem::ListedEntry>, WeftonError> {
        use wefton_state_ports::filesystem::ListedKind;
        let full = self.root.join(relative);
        let entries =
            std::fs::read_dir(&full).map_err(|e| err(ErrorCode::IoError, &e.to_string()))?;
        let mut out = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|e| err(ErrorCode::IoError, &e.to_string()))?;
            let kind = std::fs::symlink_metadata(entry.path())
                .map(|meta| {
                    if meta.is_dir() {
                        ListedKind::Directory
                    } else if meta.file_type().is_symlink() {
                        ListedKind::Symlink
                    } else if meta.is_file() {
                        ListedKind::File
                    } else {
                        ListedKind::Other
                    }
                })
                .map_err(|e| err(ErrorCode::IoError, &e.to_string()))?;
            out.push(wefton_state_ports::filesystem::ListedEntry {
                name: PathBuf::from(entry.file_name()),
                kind,
            });
        }
        Ok(out)
    }

    fn file_mode(&self, relative: &Path, expected: &EntryIdentity) -> Result<u32, WeftonError> {
        let full = self.root.join(relative);
        if identity_of(&full) != *expected {
            return Err(err(ErrorCode::Conflict, "identity changed"));
        }
        let meta = std::fs::symlink_metadata(&full)
            .map_err(|e| err(ErrorCode::IoError, &e.to_string()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            Ok(meta.permissions().mode() & 0o7777)
        }
        #[cfg(not(unix))]
        {
            let _ = meta;
            Ok(0o600)
        }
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

    fn create_private_directory(
        &self,
        relative: &Path,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        let full = self.root.join(relative);
        #[cfg(unix)]
        let created = {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new().mode(0o700).create(&full)
        };
        #[cfg(not(unix))]
        let created = std::fs::create_dir(&full);
        created.map_err(|e| err(ErrorCode::IoError, &e.to_string()))?;
        Ok(Box::new(OwnedPath {
            path: full,
            removed: self.removed.clone(),
        }))
    }

    fn read_link(&self, relative: &Path) -> Result<Option<PathBuf>, WeftonError> {
        let full = self.root.join(relative);
        match std::fs::symlink_metadata(&full) {
            Ok(meta) if meta.file_type().is_symlink() => std::fs::read_link(&full)
                .map(Some)
                .map_err(|e| err(ErrorCode::IoError, &e.to_string())),
            Ok(_) => Ok(None),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                Err(err(ErrorCode::NotFound, &e.to_string()))
            }
            Err(e) => Err(err(ErrorCode::IoError, &e.to_string())),
        }
    }

    fn create_symlink(
        &self,
        _relative: &Path,
        _target: &Path,
        _directory: bool,
    ) -> Result<(), WeftonError> {
        Err(err(ErrorCode::Unsupported, "create_symlink unused"))
    }

    fn remove_link(&self, relative: &Path) -> Result<(), WeftonError> {
        std::fs::remove_file(self.root.join(relative))
            .map_err(|e| err(ErrorCode::IoError, &e.to_string()))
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

struct OwnedPath {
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

struct Fs {
    removed: Arc<Mutex<Vec<PathBuf>>>,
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

    fn real_path(&self, path: &Path) -> Result<PathBuf, WeftonError> {
        std::fs::canonicalize(path).map_err(|e| err(ErrorCode::NotFound, &e.to_string()))
    }

    fn readable_dir(&self, _path: &Path) -> Result<bool, WeftonError> {
        Err(err(ErrorCode::Unsupported, "readable_dir unused"))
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

fn fake_history(
    proc: Arc<Proc>,
    fixture: &Fixture,
) -> wefton_review::review_history::ReviewHistory {
    review_history(
        proc,
        Arc::new(Fs {
            removed: fixture.removed.clone(),
        }),
    )
}

enum Reply {
    Exit(i32, String),
    Stderr(String),
    Interlocked,
}

struct WaitForStderr(std::sync::mpsc::Receiver<()>);

impl std::io::Read for WaitForStderr {
    fn read(&mut self, _buffer: &mut [u8]) -> std::io::Result<usize> {
        self.0
            .recv_timeout(std::time::Duration::from_secs(60))
            .map_err(|_| std::io::Error::other("stderr was not read"))?;
        Ok(0)
    }
}

struct SignalStderr(Option<std::sync::mpsc::Sender<()>>);

impl std::io::Read for SignalStderr {
    fn read(&mut self, _buffer: &mut [u8]) -> std::io::Result<usize> {
        if let Some(sender) = self.0.take() {
            let _ = sender.send(());
        }
        Ok(0)
    }
}

type Route = Arc<dyn Fn(&str, &[String]) -> Reply + Send + Sync>;
type TestPipe = Box<dyn std::io::Read + Send>;
type TestReply = (i32, TestPipe, TestPipe);

struct Proc {
    route: Route,
    seen_deadline_ms: Mutex<Option<u64>>,
    count: Mutex<usize>,
    exits: Mutex<BTreeMap<String, i32>>,
    closes: Mutex<usize>,
}

fn fake_proc(route: Route) -> Arc<Proc> {
    Arc::new(Proc {
        route,
        seen_deadline_ms: Mutex::new(None),
        count: Mutex::new(0),
        exits: Mutex::new(BTreeMap::new()),
        closes: Mutex::new(0),
    })
}

fn tree(id: &str) -> ProcessTreeIdentity {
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

struct Fixture {
    worktree: PathBuf,
    removed: Arc<Mutex<Vec<PathBuf>>>,
}

impl Fixture {
    fn new(name: &str) -> Fixture {
        let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join("u-c4-review-history")
            .join(name);
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).expect("fixture dir");
        Fixture {
            worktree: base,
            removed: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.worktree);
    }
}

fn pass_task() -> JsonValue {
    JsonValue::Object(BTreeMap::from([
        (
            "assignee".into(),
            JsonValue::String("agent_assignee".into()),
        ),
        (
            "reviews".into(),
            JsonValue::Array(vec![JsonValue::Object(BTreeMap::from([
                ("verdict".into(), JsonValue::String("PASS".into())),
                (
                    "reviewerAgentId".into(),
                    JsonValue::String("agent_reviewer".into()),
                ),
                (
                    "artifact".into(),
                    JsonValue::Object(BTreeMap::from([
                        ("format".into(), JsonValue::Number(JsonNumber::Unsigned(2))),
                        (
                            "head".into(),
                            JsonValue::String("abcd1234abcd1234abcd1234abcd1234abcd1234".into()),
                        ),
                    ])),
                ),
            ]))]),
        ),
    ]))
}

#[test]
fn r1b_review_history_git_timeout() {
    assert_eq!(reconstruction_git_timeout_ms(), 60_000);
}

#[test]
fn r1b_review_history_output_cap() {
    assert_eq!(reconstruction_output_cap_bytes(), 8 * 1024 * 1024);
}

#[test]
fn r1b_review_history_cleanup() {
    let fixture = Fixture::new("cleanup");
    let removed = fixture.removed.clone();
    let fail_on_clone = Arc::new(Mutex::new(false));
    let probe = fail_on_clone.clone();
    let route: Route = Arc::new(move |command, argv| {
        if command == "git" && argv.iter().any(|arg| arg == "clone") {
            *probe.lock().expect("clone probe") = true;
            return Reply::Exit(1, String::new());
        }
        Reply::Exit(0, String::new())
    });
    let proc = fake_proc(route);
    let fs = Arc::new(Fs {
        removed: fixture.removed.clone(),
    });
    let history = review_history(proc, fs);
    let result = reviewed_content(
        &history,
        &pass_task(),
        &fixture.worktree,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    );
    let failure = result.unwrap_err();
    assert_eq!(failure.code, ErrorCode::IoError);
    assert_eq!(failure.message, "git command failed");
    assert!(
        *fail_on_clone.lock().expect("clone probe"),
        "clone must have been attempted"
    );
    let removed_paths = removed.lock().expect("removed paths");
    assert_eq!(
        removed_paths.len(),
        1,
        "exactly one temp clone removal after git failure"
    );
    assert!(
        removed_paths[0]
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("wefton-reviewed-tree-")),
        "removed path must be the temporary reviewed-tree directory"
    );
    assert!(
        !removed_paths[0].exists(),
        "temporary clone must not remain on disk"
    );
}

#[test]
fn output_overflow_closes_process_tree() {
    let fixture = Fixture::new("output-overflow");
    let route: Route = Arc::new(|_, _| {
        Reply::Exit(
            0,
            "x".repeat(reconstruction_output_cap_bytes() as usize + 1),
        )
    });
    let proc = fake_proc(route);
    let history = fake_history(proc.clone(), &fixture);
    let result = reviewed_content(
        &history,
        &pass_task(),
        &fixture.worktree,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    );
    assert_eq!(result.unwrap_err().code, ErrorCode::LimitExceeded);
    assert_eq!(*proc.closes.lock().expect("close count"), 1);
}

#[test]
fn stderr_overflow_closes_process_tree() {
    let fixture = Fixture::new("stderr-overflow");
    let route: Route =
        Arc::new(|_, _| Reply::Stderr("x".repeat(reconstruction_output_cap_bytes() as usize + 1)));
    let proc = fake_proc(route);
    let history = fake_history(proc.clone(), &fixture);
    assert_eq!(
        reviewed_content(
            &history,
            &pass_task(),
            &fixture.worktree,
            &wefton_foundation::git_repo::GitRepo::wefton_made()
        )
        .unwrap_err()
        .code,
        ErrorCode::LimitExceeded
    );
    assert_eq!(*proc.closes.lock().expect("close count"), 1);
}

#[test]
fn no_reviews_needs_no_clone() {
    let fixture = Fixture::new("no-reviews");
    let proc = fake_proc(Arc::new(|_, _| Reply::Exit(0, String::new())));
    let history = fake_history(proc.clone(), &fixture);
    assert!(
        reviewed_content(
            &history,
            &JsonValue::Object(BTreeMap::new()),
            &fixture.worktree,
            &wefton_foundation::git_repo::GitRepo::wefton_made()
        )
        .unwrap()
        .is_none()
    );
    assert_eq!(*proc.count.lock().expect("spawn count"), 0);
}

#[test]
fn clone_output_under_cap_closes_process_tree() {
    let fixture = Fixture::new("output-under-cap");
    let proc = fake_proc(Arc::new(|_, _| Reply::Exit(0, String::new())));
    let history = fake_history(proc.clone(), &fixture);
    let _ = reviewed_content(
        &history,
        &pass_task(),
        &fixture.worktree,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    );
    assert_eq!(*proc.closes.lock().expect("close count"), 1);
}

const REVIEWED_HEAD: &str = "abcd1234abcd1234abcd1234abcd1234abcd1234";

fn artifact_mut(task: &mut JsonValue) -> Option<&mut BTreeMap<String, JsonValue>> {
    let JsonValue::Object(task) = task else {
        return None;
    };
    let JsonValue::Array(reviews) = task.get_mut("reviews")? else {
        return None;
    };
    let JsonValue::Object(review) = reviews.first_mut()? else {
        return None;
    };
    let JsonValue::Object(artifact) = review.get_mut("artifact")? else {
        return None;
    };
    Some(artifact)
}

fn scoped_task() -> JsonValue {
    let mut task = pass_task();
    if let Some(artifact) = artifact_mut(&mut task) {
        artifact.insert("scope".into(), JsonValue::String("paths".into()));
        artifact.insert(
            "filesSha256".into(),
            JsonValue::String(
                "96ca99510798f4fc54dc8b5f1d6deabdb163f8f5ad301ca4f2bf13364013ac84".into(),
            ),
        );
        artifact.insert(
            "paths".into(),
            JsonValue::Array(vec![JsonValue::String("reviewed.txt".into())]),
        );
    }
    task
}

fn history_fixture(
    fixture: &Fixture,
    diff_code: i32,
    checkout_code: i32,
) -> (
    wefton_review::review_history::ReviewHistory,
    Arc<Mutex<Vec<Vec<String>>>>,
) {
    let commands = Arc::new(Mutex::new(Vec::new()));
    let recorded = commands.clone();
    let route: Route = Arc::new(move |_, argv| {
        recorded.lock().expect("commands").push(argv.to_vec());
        if argv.iter().any(|arg| arg == "rev-list") {
            Reply::Exit(0, format!("{REVIEWED_HEAD}\n"))
        } else if argv.iter().any(|arg| arg == "checkout") {
            Reply::Exit(checkout_code, String::new())
        } else if argv.iter().any(|arg| arg == "diff") {
            Reply::Exit(diff_code, String::new())
        } else {
            Reply::Exit(0, String::new())
        }
    });
    let proc = fake_proc(route);
    let fs = Arc::new(Fs {
        removed: fixture.removed.clone(),
    });
    (review_history(proc, fs), commands)
}

#[test]
fn reviewed_path_changed() {
    let fixture = Fixture::new("reviewed-path-changed");
    let (history, commands) = history_fixture(&fixture, 1, 0);
    let result = reviewed_content(
        &history,
        &scoped_task(),
        &fixture.worktree,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .unwrap()
    .unwrap();
    assert_eq!(result.rule, ContentRule::ReviewedPathsChanged);
    assert!(result.changed);
    assert_eq!(result.reviewed_commit, REVIEWED_HEAD);
    assert!(commands.lock().unwrap().iter().any(|args| {
        args.windows(3).any(|args| {
            args[0] == "--quiet" && args[1] == "--" && Path::new(&args[2]) == fixture.worktree
        })
    }));
    // No worktree diff runs anymore: the dirty check compares commits in
    // our own repository, and without one the worktree counts as changed.
    assert!(
        commands
            .lock()
            .expect("commands")
            .iter()
            .all(|args| !args.iter().any(|arg| arg == "diff"))
    );
    assert_eq!(fixture.removed.lock().expect("removed").len(), 1);
}

#[test]
fn reviewed_path_without_trust_counts_changed() {
    let fixture = Fixture::new("reviewed-path-unchanged");
    let (history, commands) = history_fixture(&fixture, 0, 0);
    let result = reviewed_content(
        &history,
        &scoped_task(),
        &fixture.worktree,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .unwrap()
    .unwrap();
    // The scripted diff is clean, but no trust repository can be made for
    // the doubling, so the worktree counts as changed. The unchanged case
    // through the real door is `whole_tree_trust_door_with_real_git`.
    assert_eq!(result.rule, ContentRule::ReviewedPathsChanged);
    assert!(result.changed);
    assert_eq!(result.reviewed_commit, REVIEWED_HEAD);
    assert!(
        commands
            .lock()
            .expect("commands")
            .iter()
            .any(|args| args.iter().any(|arg| arg == "--first-parent"))
    );
    assert_eq!(fixture.removed.lock().expect("removed").len(), 1);
}

#[test]
fn reviewed_checkout_unavailable() {
    let fixture = Fixture::new("checkout-unavailable");
    let (history, _) = history_fixture(&fixture, 0, 1);
    let error = reviewed_content(
        &history,
        &scoped_task(),
        &fixture.worktree,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(error.message, "git command failed");
    assert_eq!(fixture.removed.lock().expect("removed").len(), 1);
}

#[test]
fn review_value_cases() {
    let fixture = Fixture::new("review-value-cases");
    let (history, commands) = history_fixture(&fixture, 0, 0);
    let values = [
        JsonValue::String(String::new()),
        JsonValue::Array(Vec::new()),
        JsonValue::String("   ".into()),
        JsonValue::Number(JsonNumber::Unsigned(0)),
        JsonValue::Number(JsonNumber::Signed(-1)),
        JsonValue::Bool(true),
        JsonValue::String("審査".into()),
        JsonValue::Array(vec![JsonValue::Null, JsonValue::Null]),
    ];
    for value in values {
        let task = JsonValue::Object(BTreeMap::from([("reviews".into(), value)]));
        assert_eq!(
            reviewed_content(
                &history,
                &task,
                &fixture.worktree,
                &wefton_foundation::git_repo::GitRepo::wefton_made()
            )
            .unwrap(),
            None
        );
    }
    let extra = JsonValue::Object(BTreeMap::from([
        ("reviews".into(), JsonValue::Array(Vec::new())),
        ("extra".into(), JsonValue::Bool(true)),
    ]));
    assert_eq!(
        reviewed_content(
            &history,
            &extra,
            &fixture.worktree,
            &wefton_foundation::git_repo::GitRepo::wefton_made()
        )
        .unwrap(),
        None
    );
    assert!(commands.lock().expect("commands").is_empty());
}

fn bounded_output_fixture(
    name: &str,
    size: usize,
) -> (
    Option<wefton_review::review_history::ReviewedContent>,
    usize,
) {
    let fixture = Fixture::new(name);
    let proc = fake_proc(Arc::new(move |_, _| Reply::Exit(0, "x".repeat(size))));
    let history = fake_history(proc.clone(), &fixture);
    let result = reviewed_content(
        &history,
        &pass_task(),
        &fixture.worktree,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .unwrap();
    let closes = *proc.closes.lock().expect("close count");
    (result, closes)
}

#[test]
fn output_below_cap() {
    let (result, closes) = bounded_output_fixture(
        "output-below-cap",
        reconstruction_output_cap_bytes() as usize - 1,
    );
    assert_eq!(result, None);
    assert_eq!(closes, 1);
}

#[test]
fn output_at_cap() {
    let (result, closes) =
        bounded_output_fixture("output-at-cap", reconstruction_output_cap_bytes() as usize);
    assert_eq!(result, None);
    assert_eq!(closes, 1);
}

#[test]
fn constructor_stores_ports() {
    let fixture = Fixture::new("constructor");
    let (history, commands) = history_fixture(&fixture, 0, 0);
    let result = reviewed_content(
        &history,
        &scoped_task(),
        &fixture.worktree,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .unwrap()
    .unwrap();
    // Changed: no trust repository can be made for the doubling.
    assert_eq!(result.rule, ContentRule::ReviewedPathsChanged);
    assert!(!commands.lock().expect("commands").is_empty());
}

#[test]
fn stderr_at_cap() {
    let fixture = Fixture::new("stderr-at-cap");
    let proc = fake_proc(Arc::new(|_, _| {
        Reply::Stderr("x".repeat(reconstruction_output_cap_bytes() as usize))
    }));
    let history = fake_history(proc.clone(), &fixture);
    assert_eq!(
        reviewed_content(
            &history,
            &pass_task(),
            &fixture.worktree,
            &wefton_foundation::git_repo::GitRepo::wefton_made()
        )
        .unwrap(),
        None
    );
    assert_eq!(*proc.closes.lock().expect("close count"), 1);
}

#[test]
fn distinct_reviewer_id_is_accepted() {
    let fixture = Fixture::new("distinct-reviewer");
    let (history, _) = history_fixture(&fixture, 0, 0);
    let mut task = scoped_task();
    if let JsonValue::Object(ref mut task) = task
        && let Some(JsonValue::Array(reviews)) = task.get_mut("reviews")
        && let Some(JsonValue::Object(review)) = reviews.first_mut()
    {
        review.insert(
            "reviewerAgentId".into(),
            JsonValue::String("unlisted_reviewer".into()),
        );
    }
    let result = reviewed_content(
        &history,
        &task,
        &fixture.worktree,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .unwrap()
    .unwrap();
    assert_eq!(result.rule, ContentRule::ReviewedPathsChanged);
    assert!(result.changed);
}

#[test]
fn format_signed_two_reconstructs() {
    let fixture = Fixture::new("format-signed-two");
    let (history, _) = history_fixture(&fixture, 0, 0);
    let mut task = scoped_task();
    if let Some(artifact) = artifact_mut(&mut task) {
        artifact.insert("format".into(), JsonValue::Number(JsonNumber::Signed(2)));
    }
    let result = reviewed_content(
        &history,
        &task,
        &fixture.worktree,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .unwrap()
    .unwrap();
    assert_eq!(result.rule, ContentRule::ReviewedPathsChanged);
}

#[test]
fn format_float_two_reconstructs() {
    let fixture = Fixture::new("format-float-two");
    let (history, _) = history_fixture(&fixture, 0, 0);
    let mut task = scoped_task();
    if let Some(artifact) = artifact_mut(&mut task) {
        artifact.insert("format".into(), JsonValue::Number(JsonNumber::Float(2.0)));
    }
    let result = reviewed_content(
        &history,
        &task,
        &fixture.worktree,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .unwrap()
    .unwrap();
    assert_eq!(result.rule, ContentRule::ReviewedPathsChanged);
}

#[test]
fn uppercase_head_is_not_a_pass() {
    let fixture = Fixture::new("uppercase-head");
    let (history, commands) = history_fixture(&fixture, 0, 0);
    let mut task = scoped_task();
    if let Some(artifact) = artifact_mut(&mut task) {
        artifact.insert("head".into(), JsonValue::String("A".repeat(40)));
    }
    assert_eq!(
        reviewed_content(
            &history,
            &task,
            &fixture.worktree,
            &wefton_foundation::git_repo::GitRepo::wefton_made()
        )
        .unwrap(),
        None
    );
    assert!(commands.lock().expect("commands").is_empty());
}

#[test]
fn reviewed_clean_head_dirty_artifact() {
    let fixture = Fixture::new("dirty-artifact");
    let (history, _) = history_fixture(&fixture, 0, 0);
    let mut task = scoped_task();
    if let Some(artifact) = artifact_mut(&mut task) {
        artifact.insert("filesSha256".into(), JsonValue::String("b".repeat(64)));
    }
    assert_eq!(
        reviewed_content(
            &history,
            &task,
            &fixture.worktree,
            &wefton_foundation::git_repo::GitRepo::wefton_made()
        )
        .unwrap(),
        None
    );
}

#[test]
fn whole_tree_pass_reconstructs() {
    let fixture = Fixture::new("whole-tree");
    let (history, _) = history_fixture(&fixture, 0, 0);
    let mut task = pass_task();
    if let Some(artifact) = artifact_mut(&mut task) {
        artifact.insert(
            "diffSha256".into(),
            JsonValue::String(
                "4f53cda18c2baa0c0354bb5f9a3ecbe5ed12ab4d8e11ba873c2f11161202b945".into(),
            ),
        );
    }
    let result = reviewed_content(
        &history,
        &task,
        &fixture.worktree,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .unwrap()
    .unwrap();
    // Changed: no trust repository can be made for the doubling. The clean
    // worktree through the real door is `whole_tree_trust_door_with_real_git`.
    assert_eq!(result.rule, ContentRule::ReviewedPathsChanged);
    assert!(result.changed);
}

#[test]
fn invalid_formats_are_not_passes() {
    let fixture = Fixture::new("invalid-formats");
    let (history, commands) = history_fixture(&fixture, 0, 0);
    for value in [
        JsonValue::Number(JsonNumber::Unsigned(1)),
        JsonValue::String("2".into()),
    ] {
        let mut task = scoped_task();
        if let JsonValue::Object(ref mut map) = task
            && let Some(JsonValue::Array(reviews)) = map.get_mut("reviews")
            && let Some(JsonValue::Object(review)) = reviews.first_mut()
            && let Some(JsonValue::Object(artifact)) = review.get_mut("artifact")
        {
            artifact.insert("format".into(), value);
        }
        assert_eq!(
            reviewed_content(
                &history,
                &task,
                &fixture.worktree,
                &wefton_foundation::git_repo::GitRepo::wefton_made()
            )
            .unwrap(),
            None
        );
    }
    assert!(commands.lock().expect("commands").is_empty());
}

#[test]
fn git_drains_stdout_and_stderr_together() {
    let fixture = Fixture::new("interlocked-pipes");
    let proc = fake_proc(Arc::new(|_, _| Reply::Interlocked));
    let history = fake_history(proc.clone(), &fixture);
    assert_eq!(
        reviewed_content(
            &history,
            &pass_task(),
            &fixture.worktree,
            &wefton_foundation::git_repo::GitRepo::wefton_made()
        )
        .unwrap(),
        None
    );
    assert_eq!(*proc.closes.lock().expect("close count"), 1);
}

fn whole_task() -> JsonValue {
    let mut task = pass_task();
    if let Some(artifact) = artifact_mut(&mut task) {
        artifact.insert(
            "diffSha256".into(),
            JsonValue::String(
                "4f53cda18c2baa0c0354bb5f9a3ecbe5ed12ab4d8e11ba873c2f11161202b945".into(),
            ),
        );
    }
    task
}

fn whole_with_untracked(
    fixture: &Fixture,
    extra: Option<&'static str>,
) -> Option<wefton_review::review_history::ReviewedContent> {
    let temp_name = Arc::new(Mutex::new(String::new()));
    let temp_probe = temp_name.clone();
    let route: Route = Arc::new(move |_, argv| {
        if argv.iter().any(|arg| arg == "clone") {
            let destination = Path::new(argv.last().expect("clone destination"));
            *temp_probe.lock().expect("temp name") = destination
                .file_name()
                .expect("temp basename")
                .to_string_lossy()
                .into_owned();
        }
        if argv.iter().any(|arg| arg == "rev-list") {
            return Reply::Exit(0, format!("{REVIEWED_HEAD}\n"));
        }
        if argv.iter().any(|arg| arg == "ls-files") {
            let guard = temp_probe.lock().expect("temp name");
            let name = guard.as_str();
            let mut output =
                format!("{name}\0{name}/\0{name}/nested\0TASK_REPORT\0TASK_REPORT.md\0");
            match extra {
                Some("similar") => output.push_str(&format!("{name}-other\0")),
                Some(path) => {
                    output.push_str(path);
                    output.push('\0');
                }
                None => {}
            }
            return Reply::Exit(0, output);
        }
        Reply::Exit(0, String::new())
    });
    let history = fake_history(fake_proc(route), fixture);
    reviewed_content(
        &history,
        &whole_task(),
        &fixture.worktree,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .unwrap()
}

#[test]
fn whole_tree_without_trust_counts_changed() {
    let fixture = Fixture::new("whole-own-temp");
    let result = whole_with_untracked(&fixture, None).unwrap();
    // The scripted listing is clean, but no trust repository can be made
    // for the doubling, so the worktree counts as changed. The own-temp
    // exclusion through the real door is `whole_tree_trust_door_with_real_git`.
    assert_eq!(result.rule, ContentRule::ReviewedPathsChanged);
    assert!(result.changed);
    assert_eq!(fixture.removed.lock().expect("removed").len(), 1);
}

#[test]
fn whole_tree_other_untracked_changes() {
    let fixture = Fixture::new("whole-other-untracked");
    let result = whole_with_untracked(&fixture, Some("other.txt")).unwrap();
    assert_eq!(result.rule, ContentRule::ReviewedPathsChanged);
    assert!(result.changed);
    assert_eq!(fixture.removed.lock().expect("removed").len(), 1);
}

#[test]
fn scoped_control_chars_match_json_stringify_digest() {
    let fixture = Fixture::new("scope-control-chars");
    let (history, _) = history_fixture(&fixture, 0, 0);
    let mut task = scoped_task();
    if let Some(artifact) = artifact_mut(&mut task) {
        artifact.insert(
            "paths".into(),
            JsonValue::Array(vec![JsonValue::String("a\u{0008}\u{000c}b".into())]),
        );
        artifact.insert(
            "filesSha256".into(),
            JsonValue::String(
                "668243bd4bbb1660915bc40596970abbd277f6c0c267b293b337b1d41d7757ef".into(),
            ),
        );
    }
    let result = reviewed_content(
        &history,
        &task,
        &fixture.worktree,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .unwrap()
    .unwrap();
    assert_eq!(result.rule, ContentRule::ReviewedPathsChanged);
    assert!(result.changed);
}

#[test]
fn whole_tree_similar_temp_name_is_untracked() {
    let fixture = Fixture::new("whole-similar-temp-name");
    let result = whole_with_untracked(&fixture, Some("similar")).unwrap();
    assert_eq!(result.rule, ContentRule::ReviewedPathsChanged);
    assert!(result.changed);
}

/// The doubling with a real data root: everything else stays the fake.
struct RealFs {
    removed: Arc<Mutex<Vec<PathBuf>>>,
    data: PathBuf,
}

impl FilesystemPort for RealFs {
    fn allocate_disposable_copy(
        &self,
        _source: &AcquisitionRequest,
        _cwd: &Path,
        _parent: &Path,
    ) -> Result<wefton_state_ports::filesystem::DisposableCopy, WeftonError> {
        Err(err(
            ErrorCode::Unsupported,
            "allocate_disposable_copy unused",
        ))
    }

    fn entry_stat(
        &self,
        _path: &Path,
    ) -> Result<wefton_state_ports::filesystem::EntryStat, WeftonError> {
        Err(err(ErrorCode::Unsupported, "entry_stat unused"))
    }

    fn real_path(&self, path: &Path) -> Result<PathBuf, WeftonError> {
        std::fs::canonicalize(path).map_err(|e| err(ErrorCode::NotFound, &e.to_string()))
    }

    fn readable_dir(&self, _path: &Path) -> Result<bool, WeftonError> {
        Err(err(ErrorCode::Unsupported, "readable_dir unused"))
    }

    fn bound_data_root(&self) -> Result<PathBuf, WeftonError> {
        Ok(self.data.clone())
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

/// The dirty check through the real door: a clean worktree reconstructs its
/// snapshot, and every kind of change counts, whatever the worker configured.
/// An ignored-but-present file counts (the old listing honored the worker's
/// ignore settings), a scope with glob characters stays literal, and a
/// submodule counts as changed.
#[test]
fn whole_tree_trust_door_with_real_git() {
    use crate::review_copy_fakes::{commit_worktree, ensure_git_repo, git, git_head};
    use sha2::{Digest, Sha256};

    let fixture = Fixture::new("whole-trust-door");
    let data = fixture.worktree.join("data-root");
    std::fs::create_dir_all(&data).expect("data root");
    let work = fixture.worktree.join("work");
    std::fs::create_dir_all(&work).expect("worktree");
    for (name, content) in [
        ("a.txt", "a\n"),
        ("reviewed.txt", "r\n"),
        ("weird.txt", "w\n"),
    ] {
        std::fs::write(work.join(name), content).expect("fixture file");
    }
    ensure_git_repo(&work);
    commit_worktree(&work);
    let history = review_history(
        Arc::new(wefton_process::tree_supervision::native_tree_supervisor(
            false,
        )),
        Arc::new(RealFs {
            removed: fixture.removed.clone(),
            data,
        }),
    );
    let whole = |head: &str| {
        let mut task = pass_task();
        if let Some(artifact) = artifact_mut(&mut task) {
            artifact.insert("head".into(), JsonValue::String(head.into()));
            artifact.insert(
                "diffSha256".into(),
                JsonValue::String(
                    "4f53cda18c2baa0c0354bb5f9a3ecbe5ed12ab4d8e11ba873c2f11161202b945".into(),
                ),
            );
        }
        task
    };
    let made = wefton_foundation::git_repo::GitRepo::wefton_made();
    let check = |task: &JsonValue| {
        reviewed_content(&history, task, &work, &made)
            .expect("reconstructs")
            .expect("a pass")
    };

    // Clean: the snapshot stands, and the clone the check itself made inside
    // the worktree does not count as untracked.
    let mut head = git_head(&work);
    let result = check(&whole(&head));
    assert_eq!(result.rule, ContentRule::SnapshotContent);
    assert!(!result.changed);

    // A modified file counts.
    std::fs::write(work.join("reviewed.txt"), "R\n").expect("modify");
    let result = check(&whole(&head));
    assert_eq!(result.rule, ContentRule::ReviewedPathsChanged);
    assert!(result.changed);
    std::fs::write(work.join("reviewed.txt"), "r\n").expect("revert");

    // An untracked file counts.
    std::fs::write(work.join("other.txt"), "o\n").expect("untracked");
    assert!(check(&whole(&head)).changed);
    std::fs::remove_file(work.join("other.txt")).expect("remove");

    // An ignored-but-present file counts: no ignore setting is honored.
    std::fs::write(work.join(".gitignore"), "ignored.txt\n").expect("ignore");
    git(&work, &["add", "-A"]);
    commit_worktree(&work);
    head = git_head(&work);
    std::fs::write(work.join("ignored.txt"), "i\n").expect("ignored");
    assert!(check(&whole(&head)).changed, "ignored files count");
    std::fs::remove_file(work.join("ignored.txt")).expect("remove");

    // A scope with glob characters stays literal: `weird.txt` is modified
    // but out of scope, and scope `we[ird].txt` matches nothing as a glob
    // would. The scoped paths must miss the checkout, as reviewed.
    let scoped = |head: &str| {
        let mut task = pass_task();
        if let Some(artifact) = artifact_mut(&mut task) {
            artifact.insert("head".into(), JsonValue::String(head.into()));
            artifact.insert("scope".into(), JsonValue::String("paths".into()));
            artifact.insert(
                "paths".into(),
                JsonValue::Array(vec![JsonValue::String("we[ird].txt".into())]),
            );
            let json = r#"[["we[ird].txt","missing",false,null]]"#;
            let digest = Sha256::digest(json.as_bytes());
            let hash: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
            artifact.insert("filesSha256".into(), JsonValue::String(hash));
        }
        task
    };
    std::fs::write(work.join("weird.txt"), "W\n").expect("out of scope");
    let result = check(&scoped(&head));
    assert_eq!(result.rule, ContentRule::SnapshotContent);
    assert!(!result.changed, "literal scope stays quiet");
    std::fs::write(work.join("weird.txt"), "w\n").expect("revert");

    // The scoped name itself, untracked, counts.
    std::fs::write(work.join("we[ird].txt"), "lit\n").expect("scoped file");
    assert!(check(&scoped(&head)).changed);
    std::fs::remove_file(work.join("we[ird].txt")).expect("remove");

    // A submodule counts as changed: its bump cannot be told without
    // reading the worker's refs. Committed straight from the index (`add`
    // would drop the link, since nothing stands at its path).
    git(
        &work,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{head},sub"),
        ],
    );
    git(
        &work,
        &[
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "user.name=test",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-m",
            "gitlink",
        ],
    );
    head = git_head(&work);
    let result = check(&whole(&head));
    assert_eq!(result.rule, ContentRule::ReviewedPathsChanged);
    assert!(result.changed);
}

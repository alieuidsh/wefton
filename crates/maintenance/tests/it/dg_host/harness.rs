pub use std::collections::{BTreeMap, BTreeSet, HashMap};
pub use std::io::Cursor;
pub use std::path::{Path, PathBuf};
pub use std::sync::{Arc, Mutex};
pub use std::time::{Duration, SystemTime, UNIX_EPOCH};
pub use wefton_contracts::platform_records::{PlatformDeadline, PlatformScope};
pub use wefton_contracts::platform_tree_records::*;
pub use wefton_execution_ports::process::*;
pub use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
pub use wefton_maintenance::ops_retention_host::*;
pub use wefton_state_ports::audit::*;
pub use wefton_state_ports::filesystem::*;
pub use wefton_state_ports::store::*;

pub fn fixture_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "unused fixture capability".into(),
        details: BTreeMap::new(),
    }
}

pub fn string(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

pub struct TempRoot(tempfile::TempDir);

impl TempRoot {
    pub fn new(tag: &str) -> Self {
        let root = tempfile::Builder::new()
            .prefix(&format!("dg-host-{tag}-"))
            .tempdir()
            .unwrap();
        Self(root)
    }

    pub fn path(&self) -> &Path {
        self.0.path()
    }
}

pub fn git(cwd: &Path, args: &[&str]) -> String {
    let output = wefton_testkit::git::command()
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("git must be installed for DG-HOST tests");
    assert!(
        output.status.success(),
        "git {} failed in {}: {}",
        args.join(" "),
        cwd.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("git output is UTF-8")
}

pub fn fmt_iso(time: SystemTime) -> String {
    let d = time.duration_since(UNIX_EPOCH).unwrap();
    let days = (d.as_secs() / 86_400) as i64;
    let seconds = d.as_secs() % 86_400;
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        seconds / 3600,
        seconds % 3600 / 60,
        seconds % 60,
        d.subsec_millis()
    )
}

#[derive(Default)]
pub struct Memory {
    pub agents: Vec<JsonValue>,
    pub tasks: Vec<StoredRecord>,
    /// Collection rows for the sweep record and its project and seat rows.
    pub records: HashMap<(String, String), StoredRecord>,
    /// Audit lines the sweep wrote, in order.
    pub audit_events: Vec<SanitizedAuditEvent>,
    pub audit_seq: u64,
    pub flip_to_idle: BTreeSet<String>,
    pub lock_fail: bool,

    pub no_boundary: bool,

    pub locks_held: BTreeSet<String>,
    pub late_owner: Option<JsonValue>,

    pub removes_unlocked: u64,
    pub removes_total: u64,
    pub fail_remove: Option<PathBuf>,

    pub task_lists: usize,
    pub late_task_assignee: Option<String>,
    pub codes: HashMap<String, i32>,
    pub next_tree: u64,
    pub get_calls: usize,
    /// Serve `list("projects"|"agents")` from the inserted store rows.
    /// Off unless a test drives the retired-leftover cleanup, which
    /// lists where the host sweep only gets.
    pub serve_store_lists: bool,
}

#[derive(Clone, Default)]
pub struct Rig(pub Arc<Mutex<Memory>>);

impl Rig {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn agent_row(
        &self,
        id: &str,
        status: &str,
        worktree: Option<&Path>,
        retired_days_ago: Option<u64>,
        now: SystemTime,
    ) {
        let retired = retired_days_ago.map(|days| now - Duration::from_secs(days * 86_400));
        let fields = BTreeMap::from([
            ("id".into(), string(id)),
            ("projectId".into(), string("p")),
            ("name".into(), string(id)),
            ("role".into(), string("worker")),
            ("status".into(), string(status)),
            (
                "worktree".into(),
                worktree
                    .map(|p| string(p.to_str().unwrap()))
                    .unwrap_or(JsonValue::Null),
            ),
            (
                "retiredAt".into(),
                retired
                    .filter(|_| status == "RETIRED")
                    .map(|t| string(&fmt_iso(t)))
                    .unwrap_or(JsonValue::Null),
            ),
            ("updatedAt".into(), string(&fmt_iso(now))),
        ]);
        self.0
            .lock()
            .unwrap()
            .agents
            .push(JsonValue::Object(fields));
    }

    pub fn task_row(&self, id: &str, assignee: &str, state: &str) {
        self.0.lock().unwrap().tasks.push(StoredRecord {
            id: id.into(),
            version: 1,
            fields: BTreeMap::from([
                ("assignee".into(), string(assignee)),
                ("state".into(), string(state)),
            ]),
        });
    }

    pub fn late_task(assignee: &str) -> StoredRecord {
        StoredRecord {
            id: "t-late".into(),
            version: 1,
            fields: BTreeMap::from([
                ("assignee".into(), string(assignee)),
                ("state".into(), string("ASSIGNED")),
            ]),
        }
    }
}

pub struct Pin(EntryKind);

impl PinnedEntry for Pin {
    fn identity(&self) -> Option<EntryIdentity> {
        Some(EntryIdentity {
            device: 1,
            inode: 1,
            birth_time: UNIX_EPOCH,
            kind: self.0.clone(),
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

pub struct FakeLock;

impl AdvisoryLock for FakeLock {
    fn touch(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

impl StatePorts for Rig {
    fn store(&self) -> &dyn StorePort {
        self
    }
    fn audit(&self) -> &dyn AuditPort {
        self
    }
    fn filesystem(&self) -> &dyn FilesystemPort {
        self
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self
    }
    fn project_store(&self, _project_id: &str) -> Result<&dyn StorePort, WeftonError> {
        Ok(self)
    }
}

impl StorePort for Rig {
    fn get(&self, _collection: &str, _id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        if matches!(
            _collection,
            "copy-sweep" | "projects" | "agents" | "retention-removal" | "runner-running"
        ) {
            let memory = self.0.lock().unwrap();
            return Ok(memory
                .records
                .get(&(_collection.to_string(), _id.to_string()))
                .cloned());
        }
        Err(fixture_error())
    }
    fn list(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        if self.0.lock().unwrap().serve_store_lists && matches!(_collection, "projects" | "agents")
        {
            let memory = self.0.lock().unwrap();
            let mut rows: Vec<StoredRecord> = memory
                .records
                .iter()
                .filter(|((collection, _), _)| collection == _collection)
                .map(|(_, row)| row.clone())
                .filter(|row| _predicate(row))
                .collect();
            rows.sort_by(|a, b| a.id.cmp(&b.id));
            return Ok(rows);
        }
        if [
            "audit-obligations",
            "projects",
            "approvals",
            "guidance-versions",
            "skills",
            "mcp-servers",
            "retention-intents",
            "retention-pending",
        ]
        .contains(&_collection)
        {
            return Ok(Vec::new());
        }
        if _collection == "tasks" {
            let mut memory = self.0.lock().unwrap();
            memory.task_lists += 1;
            let mut rows = memory.tasks.clone();
            if memory.task_lists >= 2
                && let Some(assignee) = memory.late_task_assignee.clone()
            {
                rows.push(Rig::late_task(&assignee));
            }
            return Ok(rows);
        }
        Err(fixture_error())
    }
    fn insert(
        &self,
        _collection: &str,
        _record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        if !matches!(
            _collection,
            "copy-sweep" | "projects" | "agents" | "retention-removal"
        ) {
            return Err(fixture_error());
        }
        let mut memory = self.0.lock().unwrap();
        let key = (_collection.to_string(), _record.id.clone());
        if memory.records.contains_key(&key) {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "row exists".into(),
                details: BTreeMap::new(),
            });
        }
        let stored = StoredRecord {
            id: _record.id.clone(),
            version: 1,
            fields: _record.fields.clone(),
        };
        memory.records.insert(key, stored.clone());
        Ok(DurableCommit { value: stored })
    }
    fn update(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
        _mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        if !matches!(
            _collection,
            "copy-sweep" | "projects" | "agents" | "retention-removal"
        ) {
            return Err(fixture_error());
        }
        let mut memory = self.0.lock().unwrap();
        let key = (_collection.to_string(), _id.to_string());
        let Some(current) = memory.records.get(&key).cloned() else {
            return Err(WeftonError {
                code: ErrorCode::NotFound,
                message: "row missing".into(),
                details: BTreeMap::new(),
            });
        };
        if _expected_version.is_some_and(|version| version != current.version) {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "version mismatch".into(),
                details: BTreeMap::new(),
            });
        }
        let mut draft = current.clone();
        let stored = match _mutator(&mut draft)? {
            Some(next) => StoredRecord {
                version: current.version + 1,
                ..next
            },
            None => StoredRecord {
                version: current.version + 1,
                ..draft
            },
        };
        memory.records.insert(key, stored.clone());
        Ok(DurableCommit { value: stored })
    }
    fn update_many(
        &self,
        _collection: &str,
        _patches: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        Err(fixture_error())
    }
    fn delete(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        if _collection == "retention-removal" {
            let key = (_collection.to_owned(), _id.to_owned());
            let value = self.0.lock().unwrap().records.remove(&key).is_some();
            return Ok(DurableCommit { value });
        }
        Err(fixture_error())
    }
    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        Err(fixture_error())
    }
    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        Err(fixture_error())
    }
    fn commit_audited(
        &self,
        _changes: &[AuditedChange],
        _obligations: &[AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        Err(fixture_error())
    }
    fn acquire_file_lock(
        &self,
        _lock_file: &std::path::Path,
        _options: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        Ok(Box::new(FakeLock))
    }
}

impl AuditPort for Rig {
    fn read_tail(
        &self,
        _limit: usize,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        Err(fixture_error())
    }
    fn read_since(
        &self,
        _after_seq: u64,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        Err(fixture_error())
    }
    fn append(
        &self,
        _event: &SanitizedAuditEvent,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditRecord, WeftonError> {
        let mut memory = self.0.lock().unwrap();
        memory.audit_seq += 1;
        memory.audit_events.push(_event.clone());
        Ok(AuditRecord {
            seq: memory.audit_seq,
            ts: UNIX_EPOCH,
            actor: String::new(),
            action: String::new(),
            scope: JsonValue::Null,
            correlation_id: JsonValue::Null,
            data: JsonValue::Null,
            prev_hash: String::new(),
            hash: String::new(),
            raw: JsonValue::Null,
        })
    }
    fn verify(
        &self,
        _options: &AuditVerifyOptions,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditVerification, WeftonError> {
        Err(fixture_error())
    }
    fn archive(
        &self,
        _request: &AuditArchiveRequest,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditArchiveResult, WeftonError> {
        Err(fixture_error())
    }
}

impl FilesystemPort for Rig {
    fn entry_stat(&self, _path: &std::path::Path) -> Result<EntryStat, WeftonError> {
        Err(fixture_error())
    }
    fn entry_stat_with_len(&self, path: &Path) -> Result<(EntryStat, u64), WeftonError> {
        // Like the host adapter: a plain file by its own size, never through a
        // link; anything else is refused. Fixture files hold one link each.
        let meta = std::fs::symlink_metadata(path).map_err(|_| fixture_error())?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(fixture_error());
        }
        Ok((
            EntryStat {
                link_count: 1,
                modified: meta.modified().unwrap_or(UNIX_EPOCH),
            },
            meta.len(),
        ))
    }
    fn real_path(&self, _path: &std::path::Path) -> Result<PathBuf, WeftonError> {
        match std::fs::canonicalize(_path) {
            Ok(resolved) => Ok(resolved),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Err(WeftonError {
                code: ErrorCode::NotFound,
                message: "path not found".into(),
                details: BTreeMap::new(),
            }),
            Err(_) => Err(fixture_error()),
        }
    }
    fn readable_dir(&self, _path: &std::path::Path) -> Result<bool, WeftonError> {
        Ok(_path.is_dir())
    }
    fn checked_path(
        &self,
        _path: &std::path::Path,
        _allow_missing: bool,
    ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        let meta = std::fs::symlink_metadata(_path).map_err(|_| fixture_error())?;
        let kind = if meta.is_dir() {
            EntryKind::Directory
        } else {
            EntryKind::File
        };
        Ok(Box::new(Pin(kind)))
    }
    fn acquire(
        &self,
        _request: &AcquisitionRequest,
    ) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
        if self.0.lock().unwrap().no_boundary {
            return Err(fixture_error());
        }
        Ok(Box::new(FakeBoundary {
            root: _request.registered_source.clone(),
        }))
    }
    fn allocate_disposable_copy(
        &self,
        _source: &AcquisitionRequest,
        _cwd: &std::path::Path,
        _parent: &std::path::Path,
    ) -> Result<DisposableCopy, WeftonError> {
        Err(fixture_error())
    }
}

pub struct FakeBoundary {
    root: PathBuf,
}

fn boundary_identity(kind: EntryKind) -> EntryIdentity {
    EntryIdentity {
        device: 1,
        inode: 1,
        birth_time: UNIX_EPOCH,
        kind,
    }
}

impl FakeBoundary {
    /// The caller passes paths under the acquired root; anything absolute or
    /// climbing out is refused, so a test removal can never leave the fixture.
    fn within(&self, relative: &std::path::Path) -> Result<PathBuf, WeftonError> {
        if relative.is_absolute()
            || relative.components().any(|part| {
                matches!(
                    part,
                    std::path::Component::ParentDir
                        | std::path::Component::Prefix(_)
                        | std::path::Component::RootDir
                )
            })
        {
            return Err(fixture_error());
        }
        Ok(self.root.join(relative))
    }
}

impl FilesystemBoundary for FakeBoundary {
    fn identity(&self) -> EntryIdentity {
        boundary_identity(EntryKind::Directory)
    }
    fn validate_for_launch(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn lease(
        &self,
        _relative: &std::path::Path,
        _options: &LeaseOptions,
    ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        Err(fixture_error())
    }
    fn stat(&self, path: &std::path::Path) -> Result<Option<EntryIdentity>, WeftonError> {
        match std::fs::symlink_metadata(self.within(path)?) {
            Ok(meta) if meta.is_dir() => Ok(Some(boundary_identity(EntryKind::Directory))),
            Ok(meta) if meta.is_file() => Ok(Some(boundary_identity(EntryKind::File))),
            Ok(_) => Ok(None),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err(fixture_error()),
        }
    }
    fn list(&self, dir: &std::path::Path) -> Result<Vec<PathBuf>, WeftonError> {
        let mut names = Vec::new();
        for entry in std::fs::read_dir(self.within(dir)?).map_err(|_| fixture_error())? {
            let entry = entry.map_err(|_| fixture_error())?;
            names.push(PathBuf::from(entry.file_name()));
        }
        Ok(names)
    }
    fn list_entries(&self, dir: &std::path::Path) -> Result<Vec<ListedEntry>, WeftonError> {
        let root = self.within(dir)?;
        let mut entries = Vec::new();
        for entry in std::fs::read_dir(&root).map_err(|_| fixture_error())? {
            let entry = entry.map_err(|_| fixture_error())?;
            let kind = match std::fs::symlink_metadata(entry.path()).map_err(|_| fixture_error())? {
                meta if meta.file_type().is_symlink() => ListedKind::Symlink,
                meta if meta.is_dir() => ListedKind::Directory,
                meta if meta.is_file() => ListedKind::File,
                _ => ListedKind::Other,
            };
            entries.push(ListedEntry {
                name: PathBuf::from(entry.file_name()),
                kind,
            });
        }
        Ok(entries)
    }
    fn read(&self, path: &std::path::Path) -> Result<Vec<u8>, WeftonError> {
        std::fs::read(self.within(path)?).map_err(|_| fixture_error())
    }
    fn remove_tree_expect(
        &self,
        relative: &std::path::Path,
        expected: &EntryIdentity,
    ) -> Result<bool, WeftonError> {
        let full = self.within(relative)?;
        let meta = match std::fs::symlink_metadata(&full) {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(_) => return Err(fixture_error()),
        };
        // A link is never followed and never removed as a tree.
        if !meta.is_dir() || meta.file_type().is_symlink() {
            return Err(fixture_error());
        }
        if boundary_identity(EntryKind::Directory) != *expected {
            return Err(fixture_error());
        }
        std::fs::remove_dir_all(&full).map_err(|_| fixture_error())?;
        Ok(true)
    }
    fn create_file(
        &self,
        _relative: &std::path::Path,
        _bytes: &[u8],
        _permissions: u32,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        Err(fixture_error())
    }
    fn create_directory(
        &self,
        _relative: &std::path::Path,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        Err(fixture_error())
    }
    fn read_link(&self, path: &std::path::Path) -> Result<Option<PathBuf>, WeftonError> {
        let full = self.within(path)?;
        match std::fs::symlink_metadata(&full).map_err(|_| fixture_error())? {
            meta if meta.file_type().is_symlink() => std::fs::read_link(&full)
                .map(Some)
                .map_err(|_| fixture_error()),
            _ => Ok(None),
        }
    }
    fn create_symlink(
        &self,
        _relative: &std::path::Path,
        _target: &std::path::Path,
        _directory: bool,
    ) -> Result<(), WeftonError> {
        Err(fixture_error())
    }
    fn remove_link(&self, _relative: &std::path::Path) -> Result<(), WeftonError> {
        Err(fixture_error())
    }
    fn remove_tree(&self, relative: &std::path::Path) -> Result<(), WeftonError> {
        let full = self.within(relative)?;
        let meta = match std::fs::symlink_metadata(&full) {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(_) => return Err(fixture_error()),
        };
        // A link is never followed and never removed as a tree.
        if !meta.is_dir() || meta.file_type().is_symlink() {
            return Err(fixture_error());
        }
        std::fs::remove_dir_all(&full).map_err(|_| fixture_error())
    }
    fn acquire_owned(
        &self,
        _relative: &std::path::Path,
        _expected: &EntryIdentity,
        _ownership_ref: &str,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        Err(fixture_error())
    }
    fn new_child_destination(
        &self,
        _relative: &std::path::Path,
    ) -> Result<Box<dyn RenameDestination>, WeftonError> {
        Err(fixture_error())
    }
    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

impl wefton_state_ports::credentials::CredentialPort for Rig {
    fn save(
        &self,
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
        _value: &[u8],
    ) -> Result<DurableCommit<wefton_state_ports::credentials::CredentialReference>, WeftonError>
    {
        Err(fixture_error())
    }
    fn acquire(
        &self,
        _reference: &wefton_state_ports::credentials::CredentialReference,
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
    ) -> Result<Box<dyn wefton_state_ports::credentials::CredentialLease>, WeftonError> {
        Err(fixture_error())
    }
}

pub fn tree(tree_id: String) -> ProcessTreeIdentity {
    ProcessTreeIdentity {
        interface_revision: "I04".into(),
        schema_version: 1,
        request_id: "dg-host".into(),
        scope: PlatformScope {
            os: "fixture".into(),
            user_identity: "fixture".into(),
            data_dir_identity: "data".into(),
            project_id: Some("p".into()),
        },
        reason_code: "fixture".into(),
        tree_id,
        work_identity_ref: String::new(),
        owner_epoch: 1,
        boot_identity: "fixture-boot".into(),
        root_pid: 1,
        root_start_identity: "fixture-start".into(),
        supervision_ref: "fixture".into(),
        supervision_mechanism: SupervisionMechanism::PlatformNative,
        assignment_status: AssignmentStatus::Verified,
        mechanism_evidence_ref: "fixture".into(),
        lifecycle_claim_ref: "fixture".into(),
        backend_invocation_id: "fixture".into(),
        launch_version_ref: "fixture".into(),
        created_at: UNIX_EPOCH,
        last_verified_at: UNIX_EPOCH,
    }
}

impl ProcessPort for Rig {
    fn git_runner(&self) -> &dyn wefton_execution_ports::process::GitRunPort {
        &crate::plain_git::PlainGit
    }

    fn wait_exit(
        &self,
        _tree: &ProcessTreeIdentity,
        _deadline: &PlatformDeadline,
    ) -> Result<Option<ChildExit>, WeftonError> {
        let code = self
            .0
            .lock()
            .unwrap()
            .codes
            .get(&_tree.tree_id)
            .copied()
            .unwrap_or(1);
        Ok(Some(ChildExit {
            exit_code: Some(code),
            signal: None,
        }))
    }
    fn spawn_detached(
        &self,
        _request: &ProcessSpawnRequest,
    ) -> Result<ProcessTreeIdentity, WeftonError> {
        Err(fixture_error())
    }
    fn spawn(&self, _request: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        if _request.command != "git" {
            return Err(fixture_error());
        }
        let is_remove = _request.argv.len() >= 5
            && _request.argv[0] == "-C"
            && _request.argv[2] == "worktree"
            && _request.argv[3] == "remove";
        if is_remove {
            let contender = wefton_feature_ports::agents::AgentLockRequest {
                project_id: "p".into(),
                agent_id: self
                    .0
                    .lock()
                    .unwrap()
                    .locks_held
                    .first()
                    .cloned()
                    .unwrap_or_default(),
                kind: "session".into(),
                pid: 0,
                heartbeat_ms: 5_000,
                stale_ms: 120_000,
            };
            let granted = match self.wait_agent_lock(&contender, Duration::ZERO) {
                Ok(handle) => {
                    let _ = handle.release();
                    true
                }
                Err(_) => false,
            };
            let mut memory = self.0.lock().unwrap();
            memory.removes_total += 1;
            if !granted {
            } else {
                memory.removes_unlocked += 1;
            }
            if let Some(fail) = memory.fail_remove.clone()
                && _request
                    .argv
                    .last()
                    .is_some_and(|target| std::path::Path::new(target) == fail)
            {
                memory.next_tree += 1;
                let tree_id = format!("dg-host-{}", memory.next_tree);
                memory.codes.insert(tree_id.clone(), 1);
                return Ok(ChildHandle {
                    tree: tree(tree_id),
                    stdin: Box::new(Cursor::new(Vec::new())),
                    stdout: Box::new(Cursor::new(Vec::new())),
                    stderr: Box::new(Cursor::new(b"fixture remove failed".to_vec())),
                });
            }
        }
        let output = wefton_testkit::git::command()
            .args(&_request.argv)
            .current_dir(&_request.cwd)
            .output()
            .map_err(|_| fixture_error())?;
        let mut memory = self.0.lock().unwrap();
        memory.next_tree += 1;
        let tree_id = format!("dg-host-{}", memory.next_tree);
        memory
            .codes
            .insert(tree_id.clone(), output.status.code().unwrap_or(1));
        Ok(ChildHandle {
            tree: tree(tree_id),
            stdin: Box::new(Cursor::new(Vec::new())),
            stdout: Box::new(Cursor::new(output.stdout)),
            stderr: Box::new(Cursor::new(output.stderr)),
        })
    }
    fn check_fresh_identity(
        &self,
        _request: &TreeLivenessRequest,
    ) -> Result<TreeLivenessResult, WeftonError> {
        Err(fixture_error())
    }
    fn sample_activity(
        &self,
        _tree: &ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        Err(fixture_error())
    }
    fn close_tree(&self, _request: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> {
        let code = self
            .0
            .lock()
            .unwrap()
            .codes
            .get(&_request.tree.tree_id)
            .copied()
            .unwrap_or(1);
        Ok(TreeCloseResult {
            interface_revision: _request.interface_revision.clone(),
            schema_version: _request.schema_version,
            request_id: _request.request_id.clone(),
            scope: _request.scope.clone(),
            reason_code: "fixture".into(),
            status: TreeCloseStatus::VerifiedDead,
            tree_id: _request.tree.tree_id.clone(),
            verified_scopes: vec![],
            unconfirmed_scopes: vec![],
            exit_code: Some(code),
            signal: None,
            pending_operation_id: None,
        })
    }
}

#[path = "host_agents.rs"]
mod host_agents;
pub use host_agents::*;

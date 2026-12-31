use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

use wefton_contracts::usage_check_records::Language;
use wefton_contracts::usage_records::UsageLaunchContext;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::audit::{
    AuditArchiveRequest, AuditArchiveResult, AuditPort, AuditRecord, AuditVerification,
    AuditVerifyOptions, SanitizedAuditEvent,
};
use wefton_state_ports::credentials::{CredentialLease, CredentialPort, CredentialReference};
use wefton_state_ports::filesystem::{
    AcquisitionRequest, EntryIdentity, EntryKind, EntryStat, FilesystemBoundary, FilesystemPort,
    LeaseOptions, OwnedEntry, PinnedEntry,
};
use wefton_state_ports::store::{
    AdvisoryLock, DurableCommit, InsertRecord, LockOptions, StatePorts, StorePort, StoredRecord,
    VersionedPatch,
};
use wefton_usage::resources::{
    LimitsQuery, MemoryScope, ResourceMeter, ResourceUsage, memory_bytes, memory_exit_message,
    read_resource_usage, resource_meter, start_resource_turn, usage_limits,
};

#[derive(Clone)]
enum NodeKind {
    File {
        bytes: Vec<u8>,
        inode: u64,
        nlink: u64,
    },
    Dir {
        inode: u64,
    },
    Symlink {
        inode: u64,
    },
    Fifo {
        inode: u64,
    },
}

struct MemFs {
    nodes: BTreeMap<PathBuf, NodeKind>,
    next_inode: u64,
    replace_after_stat: BTreeMap<PathBuf, PathBuf>,
    reads: Vec<PathBuf>,
    acquisitions: Vec<PathBuf>,
}

impl MemFs {
    fn new() -> Self {
        Self {
            nodes: BTreeMap::new(),
            next_inode: 2,
            replace_after_stat: BTreeMap::new(),
            reads: Vec::new(),
            acquisitions: Vec::new(),
        }
    }

    fn alloc_inode(&mut self) -> u64 {
        let i = self.next_inode;
        self.next_inode += 1;
        i
    }

    fn identity(&self, path: &PathBuf) -> Option<EntryIdentity> {
        self.nodes.get(path).map(|n| match n {
            NodeKind::File { inode, .. } => EntryIdentity {
                device: 2049,
                inode: *inode,
                birth_time: UNIX_EPOCH,
                kind: EntryKind::File,
            },
            NodeKind::Dir { inode } => EntryIdentity {
                device: 1,
                inode: *inode,
                birth_time: UNIX_EPOCH,
                kind: EntryKind::Directory,
            },
            NodeKind::Symlink { inode, .. } => EntryIdentity {
                device: 1,
                inode: *inode,
                birth_time: UNIX_EPOCH,
                kind: EntryKind::File,
            },
            NodeKind::Fifo { inode } => EntryIdentity {
                device: 1,
                inode: *inode,
                birth_time: UNIX_EPOCH,
                kind: EntryKind::File,
            },
        })
    }
}

struct UsageBoundary {
    root: PathBuf,
    fs: Arc<Mutex<MemFs>>,
}

impl UsageBoundary {
    fn rel(&self, relative: &Path) -> PathBuf {
        self.root.join(relative)
    }
}

impl FilesystemBoundary for UsageBoundary {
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
        EntryIdentity {
            device: 1,
            inode: 1,
            birth_time: UNIX_EPOCH,
            kind: EntryKind::Directory,
        }
    }

    fn validate_for_launch(&self) -> Result<(), WeftonError> {
        Ok(())
    }

    fn lease(&self, _: &Path, _: &LeaseOptions) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unsupported".into(),
            details: BTreeMap::new(),
        })
    }

    fn stat(&self, relative: &Path) -> Result<Option<EntryIdentity>, WeftonError> {
        let path = self.rel(relative);
        let fs = self.fs.lock().unwrap();
        Ok(fs.identity(&path))
    }

    fn list(&self, relative: &Path) -> Result<Vec<PathBuf>, WeftonError> {
        let dir = self.rel(relative);
        let fs = self.fs.lock().unwrap();
        Ok(fs
            .nodes
            .keys()
            .filter(|p| p.parent() == Some(dir.as_path()))
            .filter_map(|p| p.file_name().map(PathBuf::from))
            .collect())
    }

    fn read(&self, relative: &Path) -> Result<Vec<u8>, WeftonError> {
        let path = self.rel(relative);
        let mut fs = self.fs.lock().unwrap();
        fs.reads.push(path.clone());
        match fs.nodes.get(&path) {
            Some(NodeKind::File {
                bytes, nlink: 1, ..
            }) => Ok(bytes.clone()),
            Some(NodeKind::File { .. } | NodeKind::Symlink { .. } | NodeKind::Fifo { .. }) => {
                Err(unsafe_entry())
            }
            _ => Err(WeftonError {
                code: ErrorCode::NotFound,
                message: "missing".into(),
                details: BTreeMap::new(),
            }),
        }
    }

    fn create_file(
        &self,
        relative: &Path,
        bytes: &[u8],
        _: u32,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        let path = self.rel(relative);
        let mut fs = self.fs.lock().unwrap();
        if matches!(
            fs.nodes.get(&path),
            Some(
                NodeKind::File { nlink: 2.., .. }
                    | NodeKind::Symlink { .. }
                    | NodeKind::Fifo { .. }
            )
        ) {
            return Err(unsafe_entry());
        }
        if fs.nodes.contains_key(&path) {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "exists".into(),
                details: BTreeMap::new(),
            });
        }
        let inode = fs.alloc_inode();
        fs.nodes.insert(
            path.clone(),
            NodeKind::File {
                bytes: bytes.to_vec(),
                inode,
                nlink: 1,
            },
        );
        Ok(Box::new(UsageOwned {
            fs: self.fs.clone(),
            expected: fs.identity(&path).ok_or_else(unsupported)?,
            path,
        }))
    }

    fn create_directory(&self, _: &Path) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unsupported".into(),
            details: BTreeMap::new(),
        })
    }

    fn read_link(&self, _: &Path) -> Result<Option<PathBuf>, WeftonError> {
        Err(unsupported())
    }

    fn create_symlink(&self, _: &Path, _: &Path, _: bool) -> Result<(), WeftonError> {
        Err(unsupported())
    }

    fn remove_link(&self, _: &Path) -> Result<(), WeftonError> {
        Err(unsupported())
    }

    fn remove_tree(&self, _: &Path) -> Result<(), WeftonError> {
        Err(unsupported())
    }

    fn acquire_owned(
        &self,
        relative: &Path,
        expected: &EntryIdentity,
        _: &str,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        let path = self.rel(relative);
        {
            let mut fs = self.fs.lock().unwrap();
            fs.acquisitions.push(path.clone());
            if let Some(target) = fs.replace_after_stat.remove(&path)
                && let Some(replacement) = fs.nodes.remove(&target)
            {
                fs.nodes.insert(path.clone(), replacement);
            }
        }
        {
            let fs = self.fs.lock().unwrap();
            if matches!(
                fs.nodes.get(&path),
                Some(
                    NodeKind::File { nlink: 2.., .. }
                        | NodeKind::Symlink { .. }
                        | NodeKind::Fifo { .. }
                )
            ) {
                return Err(unsafe_entry());
            }
        }
        let id = self.stat(relative)?.ok_or_else(|| WeftonError {
            code: ErrorCode::NotFound,
            message: "missing".into(),
            details: BTreeMap::new(),
        })?;
        if &id != expected {
            return Err(WeftonError {
                code: ErrorCode::Forbidden,
                message: "identity".into(),
                details: BTreeMap::new(),
            });
        }
        Ok(Box::new(UsageOwned {
            fs: self.fs.clone(),
            expected: expected.clone(),
            path,
        }))
    }

    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

struct UsageOwned {
    fs: Arc<Mutex<MemFs>>,
    expected: EntryIdentity,
    path: PathBuf,
}

impl wefton_state_ports::filesystem::RenameDestination for UsageOwned {}

impl OwnedEntry for UsageOwned {
    fn identity(&self) -> EntryIdentity {
        self.expected.clone()
    }

    fn write(&mut self, bytes: &[u8], _: u32) -> Result<(), WeftonError> {
        let mut fs = self.fs.lock().unwrap();
        if fs.identity(&self.path).as_ref() != Some(&self.expected) {
            return Err(unsafe_entry());
        }
        let (inode, nlink) = match fs.nodes.get(&self.path) {
            Some(NodeKind::File {
                inode, nlink: 1, ..
            }) => (*inode, 1),
            _ => return Err(unsafe_entry()),
        };
        fs.nodes.insert(
            self.path.clone(),
            NodeKind::File {
                bytes: bytes.to_vec(),
                inode,
                nlink,
            },
        );
        Ok(())
    }

    fn rename(
        &mut self,
        _: &mut dyn wefton_state_ports::filesystem::RenameDestination,
    ) -> Result<(), WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unsupported".into(),
            details: BTreeMap::new(),
        })
    }

    fn remove(self: Box<Self>) -> Result<(), WeftonError> {
        let mut fs = self.fs.lock().unwrap();
        fs.nodes.remove(&self.path);
        Ok(())
    }
}

struct UsageFsPort {
    fs: Arc<Mutex<MemFs>>,
    roots: Arc<Mutex<BTreeMap<PathBuf, PathBuf>>>,
}

impl UsageFsPort {
    fn new() -> Self {
        Self {
            fs: Arc::new(Mutex::new(MemFs::new())),
            roots: Arc::new(Mutex::new(BTreeMap::new())),
        }
    }

    fn register_root(&self, path: PathBuf) {
        self.roots
            .lock()
            .unwrap()
            .insert(path.clone(), path.clone());
        let mut fs = self.fs.lock().unwrap();
        if !fs.nodes.contains_key(&path) {
            let inode = fs.alloc_inode();
            fs.nodes.insert(path, NodeKind::Dir { inode });
        }
    }

    fn put_file(&self, path: &Path, bytes: &[u8]) {
        let mut fs = self.fs.lock().unwrap();
        let inode = fs.alloc_inode();
        fs.nodes.insert(
            path.to_path_buf(),
            NodeKind::File {
                bytes: bytes.to_vec(),
                inode,
                nlink: 1,
            },
        );
    }

    fn put_symlink(&self, path: &Path, _target: PathBuf) {
        let mut fs = self.fs.lock().unwrap();
        let inode = fs.alloc_inode();
        fs.nodes
            .insert(path.to_path_buf(), NodeKind::Symlink { inode });
    }

    fn put_fifo(&self, path: &Path) {
        let mut fs = self.fs.lock().unwrap();
        let inode = fs.alloc_inode();
        fs.nodes
            .insert(path.to_path_buf(), NodeKind::Fifo { inode });
    }

    fn hardlink(&self, from: &Path, to: &Path) {
        let mut fs = self.fs.lock().unwrap();
        if let Some(NodeKind::File { bytes, inode, .. }) = fs.nodes.get(from).cloned() {
            fs.nodes.insert(
                from.to_path_buf(),
                NodeKind::File {
                    bytes: bytes.clone(),
                    inode,
                    nlink: 2,
                },
            );
            fs.nodes.insert(
                to.to_path_buf(),
                NodeKind::File {
                    bytes,
                    inode,
                    nlink: 2,
                },
            );
        }
    }

    fn schedule_replacement(&self, path: &Path, replacement: PathBuf) {
        self.fs
            .lock()
            .unwrap()
            .replace_after_stat
            .insert(path.to_path_buf(), replacement);
    }

    fn read_bytes(&self, path: &Path) -> Vec<u8> {
        self.fs
            .lock()
            .unwrap()
            .nodes
            .get(path)
            .and_then(|n| match n {
                NodeKind::File { bytes, .. } => Some(bytes.clone()),
                _ => None,
            })
            .unwrap_or_default()
    }
}

impl FilesystemPort for UsageFsPort {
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
    fn entry_stat(&self, path: &Path) -> Result<EntryStat, WeftonError> {
        let fs = self.fs.lock().unwrap();
        match fs.nodes.get(path) {
            Some(NodeKind::File { nlink, .. }) => Ok(EntryStat {
                link_count: *nlink,
                modified: UNIX_EPOCH,
            }),
            _ => Err(unsupported()),
        }
    }

    fn real_path(&self, _: &Path) -> Result<PathBuf, WeftonError> {
        Err(unsupported())
    }

    fn readable_dir(&self, _: &Path) -> Result<bool, WeftonError> {
        Ok(false)
    }

    fn checked_path(
        &self,
        path: &Path,
        allow_missing: bool,
    ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        let exists = self
            .fs
            .lock()
            .unwrap()
            .nodes
            .contains_key(&path.to_path_buf())
            || self.roots.lock().unwrap().contains_key(path);
        if !exists && !allow_missing {
            return Err(WeftonError {
                code: ErrorCode::NotFound,
                message: "missing".into(),
                details: BTreeMap::new(),
            });
        }
        Ok(Box::new(UsagePinned {
            fs: self.fs.clone(),
            path: path.to_path_buf(),
        }))
    }

    fn acquire(
        &self,
        request: &AcquisitionRequest,
    ) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
        Ok(Box::new(UsageBoundary {
            root: request.registered_source.clone(),
            fs: self.fs.clone(),
        }))
    }
}

struct UsagePinned {
    fs: Arc<Mutex<MemFs>>,
    path: PathBuf,
}

impl PinnedEntry for UsagePinned {
    fn identity(&self) -> Option<EntryIdentity> {
        self.fs.lock().unwrap().identity(&self.path)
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

struct MemStore {
    collections: Arc<Mutex<BTreeMap<String, BTreeMap<String, StoredRecord>>>>,
}

impl MemStore {
    fn new() -> Self {
        Self {
            collections: Arc::new(Mutex::new(BTreeMap::new())),
        }
    }
}

impl StorePort for MemStore {
    #[rustfmt::skip]
    fn commit_audited(&self, _changes: &[wefton_state_ports::store::AuditedChange], _obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<wefton_state_ports::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "audited commit not implemented".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audited_commit_not_implemented".to_string()))]) }) }
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        Ok(self
            .collections
            .lock()
            .unwrap()
            .get(collection)
            .and_then(|c| c.get(id).cloned()))
    }

    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        Ok(self
            .collections
            .lock()
            .unwrap()
            .get(collection)
            .map(|c| c.values().filter(|r| predicate(r)).cloned().collect())
            .unwrap_or_default())
    }

    fn insert(
        &self,
        _: &str,
        _: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unsupported".into(),
            details: BTreeMap::new(),
        })
    }

    fn update(
        &self,
        _: &str,
        _: &str,
        _: Option<u64>,
        _: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unsupported".into(),
            details: BTreeMap::new(),
        })
    }

    fn update_many(
        &self,
        _: &str,
        _: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unsupported".into(),
            details: BTreeMap::new(),
        })
    }

    fn delete(&self, _: &str, _: &str, _: Option<u64>) -> Result<DurableCommit<bool>, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unsupported".into(),
            details: BTreeMap::new(),
        })
    }

    fn prune(
        &self,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
        _: bool,
    ) -> Result<Vec<String>, WeftonError> {
        Ok(Vec::new())
    }

    fn archive_and_prune(
        &self,
        _: &str,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
        _: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unsupported".into(),
            details: BTreeMap::new(),
        })
    }

    fn acquire_file_lock(
        &self,
        _: &Path,
        _: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unsupported".into(),
            details: BTreeMap::new(),
        })
    }
}

struct MemAudit;

impl AuditPort for MemAudit {
    fn read_tail(&self, _: usize, _: &mut dyn FnMut(u64)) -> Result<Vec<AuditRecord>, WeftonError> {
        Ok(Vec::new())
    }

    fn read_since(&self, _: u64, _: &mut dyn FnMut(u64)) -> Result<Vec<AuditRecord>, WeftonError> {
        Ok(Vec::new())
    }

    fn append(
        &self,
        _: &SanitizedAuditEvent,
        _: &mut dyn FnMut(u64),
    ) -> Result<AuditRecord, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unsupported".into(),
            details: BTreeMap::new(),
        })
    }

    fn verify(
        &self,
        _: &AuditVerifyOptions,
        _: &mut dyn FnMut(u64),
    ) -> Result<AuditVerification, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unsupported".into(),
            details: BTreeMap::new(),
        })
    }

    fn archive(
        &self,
        _: &AuditArchiveRequest,
        _: &mut dyn FnMut(u64),
    ) -> Result<AuditArchiveResult, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unsupported".into(),
            details: BTreeMap::new(),
        })
    }
}

struct MemCreds;

impl CredentialPort for MemCreds {
    fn save(
        &self,
        _: &UsageLaunchContext,
        _: &[u8],
    ) -> Result<DurableCommit<CredentialReference>, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unsupported".into(),
            details: BTreeMap::new(),
        })
    }

    fn acquire(
        &self,
        _: &CredentialReference,
        _: &UsageLaunchContext,
    ) -> Result<Box<dyn CredentialLease>, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unsupported".into(),
            details: BTreeMap::new(),
        })
    }
}

struct MemState {
    store: Arc<MemStore>,
    fs: Arc<UsageFsPort>,
}

fn unsafe_entry() -> WeftonError {
    WeftonError {
        code: ErrorCode::Forbidden,
        message: "unsafe entry".into(),
        details: BTreeMap::from([("reason".into(), JsonValue::String("EUNSAFE".into()))]),
    }
}

fn unsupported() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "unsupported".into(),
        details: BTreeMap::new(),
    }
}

impl StatePorts for MemState {
    fn project_store(&self, _: &str) -> Result<&dyn StorePort, WeftonError> {
        Err(unsupported())
    }

    fn store(&self) -> &dyn StorePort {
        self.store.as_ref()
    }

    fn audit(&self) -> &dyn AuditPort {
        &MemAudit
    }

    fn filesystem(&self) -> &dyn FilesystemPort {
        self.fs.as_ref()
    }

    fn credentials(&self) -> &dyn CredentialPort {
        &MemCreds
    }
}

fn mk_meter(fs: Arc<UsageFsPort>, store: Arc<MemStore>) -> ResourceMeter {
    resource_meter(fs.clone(), Arc::new(MemState { store, fs }))
}

#[test]
fn edge_resource_meter_ports() {
    let fs = Arc::new(UsageFsPort::new());
    let store = Arc::new(MemStore::new());
    let meter = mk_meter(fs, store);
    assert_eq!(memory_bytes("1g"), Some(1024u64.pow(3)));
    let _ = meter;
}

#[test]
fn edge_resource_matrix_guards() {
    assert_eq!(memory_bytes(""), None);
    assert_eq!(memory_bytes("0"), Some(0));
}

fn usage_json(
    turn: &str,
    finished: bool,
    memory: u64,
    extra: BTreeMap<String, JsonValue>,
) -> String {
    let mut root = BTreeMap::from([
        ("turnId".into(), JsonValue::String(turn.into())),
        ("finished".into(), JsonValue::Bool(finished)),
        (
            "memoryPeakBytes".into(),
            JsonValue::Number(JsonNumber::Unsigned(memory)),
        ),
        (
            "pidsPeak".into(),
            JsonValue::Number(JsonNumber::Unsigned(3)),
        ),
        (
            "cpuSeconds".into(),
            JsonValue::Number(JsonNumber::Float(0.5)),
        ),
    ]);
    root.extend(extra);
    json_string(&JsonValue::Object(root))
}

fn json_string(value: &JsonValue) -> String {
    match value {
        JsonValue::Null => "null".into(),
        JsonValue::Bool(b) => b.to_string(),
        JsonValue::Number(n) => match n {
            JsonNumber::Signed(v) => v.to_string(),
            JsonNumber::Unsigned(v) => v.to_string(),
            JsonNumber::Float(v) => v.to_string(),
        },
        JsonValue::String(s) => format!("\"{}\"", s.replace('\\', "\\\\").replace('\"', "\\\"")),
        JsonValue::Array(items) => {
            let inner: Vec<_> = items.iter().map(json_string).collect();
            format!("[{}]", inner.join(","))
        }
        JsonValue::Object(map) => {
            let inner: Vec<_> = map
                .iter()
                .map(|(k, v)| format!("\"{k}\":{}", json_string(v)))
                .collect();
            format!("{{{}}}", inner.join(","))
        }
    }
}

#[test]
fn u13_resources_normal_exit() {
    let msg = memory_exit_message(Some(0), None, "1g", "worker", "p1", Language::En);
    assert_eq!(msg, None);
}

#[test]
fn u13_resources_oom_english() {
    let usage = ResourceUsage {
        memory_peak_bytes: None,
        pids_peak: None,
        cpu_seconds: None,
        oom_kills: Some(1),
        memory_scope: MemoryScope::ContainerLifetime,
        pids_scope: wefton_usage::resources::PidsScope::ContainerLifetime,
        sample_interval_ms: 100,
        snapshot_confirmed: true,
        measured_at: UNIX_EPOCH,
    };
    let msg = memory_exit_message(
        Some(137),
        Some(&usage),
        "2g",
        "worker",
        "proj",
        Language::En,
    )
    .expect("message");
    assert_eq!(
        msg,
        "The container ran out of memory and was killed (role worker, limit 2g). Memory limits live in the sandbox file; a project value wins over it, set one with: wefton project limits set 'memory.worker=<size>' --project proj --actor 'human:<name>'"
    );
}

#[test]
fn u13_resources_exit_137_uncertain() {
    let msg = memory_exit_message(Some(137), None, "512m", "reviewer", "proj", Language::En)
        .expect("message");
    assert_eq!(
        msg,
        "The container was killed (exit 137); it may have run out of memory (role reviewer, limit 512m). Memory limits live in the sandbox file; a project value wins over it, set one with: wefton project limits set 'memory.reviewer=<size>' --project proj --actor 'human:<name>'"
    );
}

#[test]
fn u8_resources_no_measurements() {
    let fs = Arc::new(UsageFsPort::new());
    let store = Arc::new(MemStore::new());
    let meter = mk_meter(fs, store);
    let rows = usage_limits(
        &meter,
        &LimitsQuery {
            project: "p".into(),
            runtime: None,
            since: None,
        },
        "human:test",
    )
    .expect("ok");
    assert_eq!(rows.len(), 0);
}

#[test]
fn u13_resources_oracle_oom() {
    let usage = ResourceUsage {
        memory_peak_bytes: None,
        pids_peak: None,
        cpu_seconds: None,
        oom_kills: Some(1),
        memory_scope: MemoryScope::ContainerLifetime,
        pids_scope: wefton_usage::resources::PidsScope::ContainerLifetime,
        sample_interval_ms: 100,
        snapshot_confirmed: true,
        measured_at: UNIX_EPOCH,
    };
    let confirmed = memory_exit_message(Some(137), Some(&usage), "2g", "worker", "p", Language::En)
        .expect("confirmed");
    assert_eq!(
        confirmed,
        "The container ran out of memory and was killed (role worker, limit 2g). Memory limits live in the sandbox file; a project value wins over it, set one with: wefton project limits set 'memory.worker=<size>' --project p --actor 'human:<name>'"
    );
    let uncertain = memory_exit_message(Some(137), None, "512m", "reviewer", "p", Language::En)
        .expect("uncertain");
    assert_eq!(
        uncertain,
        "The container was killed (exit 137); it may have run out of memory (role reviewer, limit 512m). Memory limits live in the sandbox file; a project value wins over it, set one with: wefton project limits set 'memory.reviewer=<size>' --project p --actor 'human:<name>'"
    );
    assert_eq!(
        memory_exit_message(Some(0), None, "1g", "reviewer", "p", Language::En),
        None
    );
}

#[test]
fn u8_resources_oracle_stale_turn() {
    let fs = Arc::new(UsageFsPort::new());
    let store = Arc::new(MemStore::new());
    let usage_dir = PathBuf::from("/usage/worker");
    fs.register_root(usage_dir.clone());
    let meter = mk_meter(fs.clone(), store);
    fs.put_file(
        &usage_dir.join("usage.json"),
        usage_json("turn1", true, 1234, BTreeMap::new()).as_bytes(),
    );
    start_resource_turn(&meter, &usage_dir, "turn1");
    assert_eq!(fs.read_bytes(&usage_dir.join("turn")), b"turn1");
    let measured = read_resource_usage(&meter, &usage_dir, "turn1").expect("read");
    assert_eq!(measured.memory_peak_bytes, Some(1234));
    assert_eq!(read_resource_usage(&meter, &usage_dir, "turn2"), None);
}

#[test]
fn u8_resources_oracle_symlink_marker() {
    let fs = Arc::new(UsageFsPort::new());
    let store = Arc::new(MemStore::new());
    let usage_dir = PathBuf::from("/usage/symlink");
    let outside = PathBuf::from("/outside/target");
    fs.register_root(usage_dir.clone());
    fs.put_file(&outside, b"original");
    fs.put_symlink(&usage_dir.join("turn"), outside.clone());
    let meter = mk_meter(fs.clone(), store);
    start_resource_turn(&meter, &usage_dir, "turn1");
    assert_eq!(fs.read_bytes(&outside), b"original");
}

#[test]
fn u8_resources_oracle_unsafe_read() {
    let fs = Arc::new(UsageFsPort::new());
    let store = Arc::new(MemStore::new());
    let usage_dir = PathBuf::from("/usage/unsafe");
    fs.register_root(usage_dir.clone());
    let host = PathBuf::from("/host/private");
    fs.put_file(&host, br#"{"turnId":"turn1","finished":true,"memoryPeakBytes":1234,"secret":"private host file"}"#);
    fs.put_symlink(&usage_dir.join("usage.json"), host.clone());
    let meter = mk_meter(fs.clone(), store);
    assert_eq!(read_resource_usage(&meter, &usage_dir, "turn1"), None);
    fs.nodes_remove_symlink(&usage_dir.join("usage.json"));
    let mut padded = usage_json("turn1", true, 1234, BTreeMap::new());
    padded.push_str(&" ".repeat(16_384 - padded.len()));
    fs.put_file(&usage_dir.join("usage.json"), padded.as_bytes());
    assert_eq!(
        read_resource_usage(&meter, &usage_dir, "turn1").and_then(|u| u.memory_peak_bytes),
        Some(1234)
    );
    padded.push(' ');
    fs.put_file(&usage_dir.join("usage.json"), padded.as_bytes());
    assert_eq!(read_resource_usage(&meter, &usage_dir, "turn1"), None);
    let body = usage_json(
        "turn1",
        true,
        0,
        BTreeMap::from([
            (
                "memoryPeakBytes".into(),
                JsonValue::String("private".into()),
            ),
            ("pidsPeak".into(), JsonValue::Number(JsonNumber::Signed(-1))),
            ("cpuSeconds".into(), JsonValue::Null),
            ("oomKills".into(), JsonValue::String("1".into())),
            ("measuredAt".into(), JsonValue::String("private".into())),
            ("arbitrary".into(), JsonValue::String("private".into())),
        ]),
    );
    fs.put_file(&usage_dir.join("usage.json"), body.as_bytes());
    let result = read_resource_usage(&meter, &usage_dir, "turn1").expect("parsed");
    assert_eq!(result.memory_peak_bytes, None);
    assert_eq!(result.pids_peak, None);
    assert_eq!(result.cpu_seconds, None);
    assert_eq!(result.oom_kills, None);
}

impl UsageFsPort {
    fn nodes_remove_symlink(&self, path: &Path) {
        self.fs.lock().unwrap().nodes.remove(path);
    }
}

#[test]
fn b4_resources_turn_fifo() {
    assert!(assert_boundary_refusal("turn", "fifo"));
}

#[test]
fn b4_resources_turn_symlink() {
    assert!(assert_boundary_refusal("turn", "symlink"));
}

#[test]
fn b4_resources_turn_hardlink() {
    assert!(assert_boundary_refusal("turn", "hardlink"));
}

#[test]
fn b4_resources_turn_replacement() {
    assert!(assert_boundary_refusal("turn", "replacement"));
}

#[test]
fn b4_resources_snapshot_fifo() {
    assert!(assert_boundary_refusal("snapshot", "fifo"));
}

#[test]
fn b4_resources_snapshot_symlink() {
    assert!(assert_boundary_refusal("snapshot", "symlink"));
}

#[test]
fn b4_resources_snapshot_hardlink() {
    assert!(assert_boundary_refusal("snapshot", "hardlink"));
}

#[test]
fn b4_resources_snapshot_replacement() {
    assert!(assert_boundary_refusal("snapshot", "replacement"));
}

fn assert_boundary_refusal(marker: &str, kind: &str) -> bool {
    let fs = Arc::new(UsageFsPort::new());
    let store = Arc::new(MemStore::new());
    let usage_dir = PathBuf::from(format!("/usage/b4-{marker}"));
    let sentinel_outside = PathBuf::from(format!("/sentinel/outside-{marker}"));
    let sentinel_inside = usage_dir.join("inside-sentinel");
    fs.register_root(usage_dir.clone());
    fs.put_file(&sentinel_outside, b"outside");
    fs.put_file(&sentinel_inside, b"inside");
    match kind {
        "regular" => fs.put_file(&usage_dir.join(marker), b"original"),
        "fifo" => fs.put_fifo(&usage_dir.join(marker)),
        "symlink" => fs.put_symlink(&usage_dir.join(marker), sentinel_outside.clone()),
        "hardlink" => {
            fs.put_file(&usage_dir.join(marker), b"original");
            fs.hardlink(&usage_dir.join(marker), &usage_dir.join("other-link"));
        }
        "replacement" => {
            fs.put_file(&usage_dir.join(marker), b"original");
            fs.schedule_replacement(
                &usage_dir.join(marker),
                usage_dir.join("replacement-target"),
            );
            fs.put_file(&usage_dir.join("replacement-target"), b"replaced");
        }
        _ => panic!("unknown kind"),
    }
    let meter = mk_meter(fs.clone(), store);
    if marker == "turn" {
        start_resource_turn(&meter, &usage_dir, "turn-id");
        {
            let state = fs.fs.lock().unwrap();
            assert_eq!(state.acquisitions, vec![usage_dir.join("turn")]);
            assert!(state.reads.is_empty());
        }
        assert_eq!(fs.read_bytes(&sentinel_outside), b"outside");
        assert_eq!(fs.read_bytes(&sentinel_inside), b"inside");
    } else {
        fs.put_file(
            &usage_dir.join("usage.json"),
            usage_json("turn-id", false, 1, BTreeMap::new()).as_bytes(),
        );
        let result = read_resource_usage(&meter, &usage_dir, "turn-id");
        assert_eq!(result.is_some(), kind == "regular");
        {
            let state = fs.fs.lock().unwrap();
            assert_eq!(state.acquisitions, vec![usage_dir.join("snapshot")]);
            let expected_reads = if kind == "regular" { 2 } else { 1 };
            assert_eq!(
                state.reads,
                vec![usage_dir.join("usage.json"); expected_reads]
            );
        }
        assert_eq!(fs.read_bytes(&sentinel_outside), b"outside");
        assert_eq!(fs.read_bytes(&sentinel_inside), b"inside");
    }
    if kind != "replacement" && kind != "regular" {
        let boundary = UsageBoundary {
            root: usage_dir.clone(),
            fs: fs.fs.clone(),
        };
        let error = boundary
            .read(Path::new(marker))
            .expect_err("unsafe read refused");
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("EUNSAFE".into()))
        );
        let id = boundary.stat(Path::new(marker)).unwrap().unwrap();
        let error = match boundary.acquire_owned(Path::new(marker), &id, "usage-marker") {
            Err(error) => error,
            Ok(_) => panic!("unsafe write accepted"),
        };
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("EUNSAFE".into()))
        );
        let error = match boundary.create_file(Path::new(marker), b"new", 0o600) {
            Err(error) => error,
            Ok(_) => panic!("unsafe create accepted"),
        };
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("EUNSAFE".into()))
        );
    }
    let guard = fs.fs.lock().unwrap();
    let node = guard.nodes.get(&usage_dir.join(marker));
    match kind {
        "regular" if marker == "turn" => assert!(
            matches!(node, Some(NodeKind::File { bytes, .. }) if bytes.as_slice() == b"turn-id")
        ),
        "regular" => assert!(
            matches!(node, Some(NodeKind::File { bytes, .. }) if bytes.as_slice() != b"original")
        ),
        "fifo" => assert!(matches!(node, Some(NodeKind::Fifo { .. }))),
        "symlink" => assert!(matches!(node, Some(NodeKind::Symlink { .. }))),
        "hardlink" => assert!(
            matches!(node, Some(NodeKind::File { bytes, .. }) if bytes.as_slice() == b"original")
        ),
        "replacement" => assert!(
            matches!(node, Some(NodeKind::File { bytes, .. }) if bytes.as_slice() == b"replaced")
        ),
        _ => unreachable!(),
    }
    true
}

#[test]
fn b4_resources_turn_regular() {
    assert!(assert_boundary_refusal("turn", "regular"));
}

#[test]
fn b4_resources_snapshot_regular() {
    assert!(assert_boundary_refusal("snapshot", "regular"));
}

#[test]
fn memory_bytes_overflow_is_rejected() {
    assert_eq!(memory_bytes("18446744073709551615g"), None);
    assert_eq!(
        memory_bytes("17179869183g"),
        Some(18_446_744_072_635_809_792)
    );
}

#[test]
fn healthy_resource_markers_are_written() {
    let fs = Arc::new(UsageFsPort::new());
    let dir = PathBuf::from("/usage/healthy");
    fs.register_root(dir.clone());
    fs.put_file(&dir.join("turn"), b"old");
    fs.put_file(&dir.join("snapshot"), b"old");
    fs.put_file(
        &dir.join("usage.json"),
        usage_json("turn-id", false, 1, BTreeMap::new()).as_bytes(),
    );
    let meter = mk_meter(fs.clone(), Arc::new(MemStore::new()));
    start_resource_turn(&meter, &dir, "turn-id");
    assert_eq!(fs.read_bytes(&dir.join("turn")), b"turn-id");
    assert!(read_resource_usage(&meter, &dir, "turn-id").is_some());
    assert_ne!(fs.read_bytes(&dir.join("snapshot")), b"old");
}

#[test]
fn resource_usage_rejects_bad_dates_and_excessive_nesting() {
    let fs = Arc::new(UsageFsPort::new());
    let dir = PathBuf::from("/usage/malformed");
    fs.register_root(dir.clone());
    let meter = mk_meter(fs.clone(), Arc::new(MemStore::new()));
    for value in ["2026-13-01T00:00:00Z", "2026-01-00T00:00:00Z"] {
        let json = usage_json(
            "turn1",
            true,
            1,
            BTreeMap::from([("measuredAt".into(), JsonValue::String(value.into()))]),
        );
        fs.put_file(&dir.join("usage.json"), json.as_bytes());
        assert_eq!(
            read_resource_usage(&meter, &dir, "turn1").map(|u| u.measured_at),
            Some(UNIX_EPOCH)
        );
    }
    fs.put_file(&dir.join("usage.json"), &vec![b'['; 16_384]);
    assert_eq!(read_resource_usage(&meter, &dir, "turn1"), None);
}

#[test]
fn edge_oom_counter_zero_normal_exit() {
    let usage = ResourceUsage {
        memory_peak_bytes: None,
        pids_peak: None,
        cpu_seconds: None,
        oom_kills: Some(0),
        memory_scope: MemoryScope::ContainerLifetime,
        pids_scope: wefton_usage::resources::PidsScope::ContainerLifetime,
        sample_interval_ms: 100,
        snapshot_confirmed: true,
        measured_at: UNIX_EPOCH,
    };
    assert_eq!(
        memory_exit_message(Some(0), Some(&usage), "1g", "worker", "p", Language::En),
        None
    );
}

#[test]
fn edge_oom_counter_absent_exit_137() {
    let usage = ResourceUsage {
        memory_peak_bytes: None,
        pids_peak: None,
        cpu_seconds: None,
        oom_kills: None,
        memory_scope: MemoryScope::ContainerLifetime,
        pids_scope: wefton_usage::resources::PidsScope::ContainerLifetime,
        sample_interval_ms: 100,
        snapshot_confirmed: true,
        measured_at: UNIX_EPOCH,
    };
    assert_eq!(
        memory_exit_message(
            Some(137),
            Some(&usage),
            "512m",
            "reviewer",
            "proj",
            Language::En
        )
        .as_deref(),
        Some(
            "The container was killed (exit 137); it may have run out of memory (role reviewer, limit 512m). Memory limits live in the sandbox file; a project value wins over it, set one with: wefton project limits set 'memory.reviewer=<size>' --project proj --actor 'human:<name>'"
        )
    );
}

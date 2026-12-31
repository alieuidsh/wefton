use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
use wefton_contracts::usage_records::UsageLaunchContext;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_review::review::packet::{PacketInput, publish};
use wefton_review::review::packet_retention::{
    PacketRetentionReport, PacketRetentionRequest, effective_run_log_days, prune_review_packets,
};
use wefton_state_ports::audit::{
    AuditArchiveRequest, AuditArchiveResult, AuditPort, AuditRecord, AuditVerification,
    AuditVerifyOptions, SanitizedAuditEvent,
};
use wefton_state_ports::credentials::{CredentialLease, CredentialPort, CredentialReference};
use wefton_state_ports::filesystem::{
    AcquisitionRequest, EntryIdentity, EntryKind, FilesystemBoundary, FilesystemPort, LeaseOptions,
    OwnedEntry, PinnedEntry,
};
use wefton_state_ports::store::{
    AdvisoryLock, DurableCommit, InsertRecord, LockOptions, StatePorts, StorePort, StoredRecord,
    VersionedPatch,
};

fn now() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(100 * 86_400)
}

fn days_ago(days: u64) -> SystemTime {
    now() - Duration::from_secs(days * 86_400)
}

const OLD_ISO: &str = "1970-01-10T00:00:00.000Z";
const NEW_ISO: &str = "1970-04-09T00:00:00.000Z";

#[derive(Default)]
struct Mem {
    files: BTreeMap<String, Vec<u8>>,
    dirs: BTreeSet<String>,
    links: BTreeMap<String, String>,

    flap: BTreeMap<String, String>,
    flap_pending: BTreeMap<String, String>,
    mtimes: BTreeMap<String, SystemTime>,
    inodes: BTreeMap<String, u64>,
    records: BTreeMap<(String, String), StoredRecord>,
    next: u64,

    pending_destination: Option<String>,
}

type Shared = Arc<Mutex<Mem>>;

fn lock(mem: &Shared) -> MutexGuard<'_, Mem> {
    mem.lock().unwrap_or_else(|e| e.into_inner())
}

fn err(code: ErrorCode, message: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.to_string(),
        details: BTreeMap::new(),
    }
}

fn eunsafe() -> WeftonError {
    WeftonError {
        code: ErrorCode::Forbidden,
        message: "filesystem boundary changed or contains a link or special file".to_string(),
        details: BTreeMap::from([("reason".to_string(), txt("EUNSAFE"))]),
    }
}

fn text_of(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn join(root: &str, relative: &Path) -> String {
    text_of(&Path::new(root).join(relative))
}

impl Mem {
    fn bump(&mut self, path: &str) {
        self.next += 1;
        self.inodes.insert(path.to_string(), self.next);
    }

    fn add_dir(&mut self, path: &str) {
        if self.dirs.insert(path.to_string()) {
            self.bump(path);
        }
        self.mtimes.entry(path.to_string()).or_insert_with(now);
    }

    fn put_file(&mut self, path: &str, bytes: &[u8]) {
        let mut parent = Path::new(path).parent();
        while let Some(dir) = parent {
            let name = text_of(dir);
            if !name.is_empty() {
                self.add_dir(&name);
            }
            parent = dir.parent();
        }
        self.files.insert(path.to_string(), bytes.to_vec());
        self.mtimes.entry(path.to_string()).or_insert_with(now);
        self.bump(path);
    }

    fn identity(&self, path: &str) -> Option<EntryIdentity> {
        let kind = if self.files.contains_key(path) || self.links.contains_key(path) {
            EntryKind::File
        } else if self.dirs.contains(path) {
            EntryKind::Directory
        } else {
            return None;
        };
        Some(EntryIdentity {
            device: 1,
            inode: self.inodes.get(path).copied().unwrap_or(0),
            birth_time: UNIX_EPOCH,
            kind,
        })
    }

    fn resolve(&self, path: &str) -> String {
        for (link, target) in &self.links {
            if path == link {
                return target.clone();
            }
            if let Some(rest) = path.strip_prefix(&format!("{link}/")) {
                return format!("{target}/{rest}");
            }
        }
        path.to_string()
    }
}

struct Pin(EntryIdentity);

impl PinnedEntry for Pin {
    fn identity(&self) -> Option<EntryIdentity> {
        Some(self.0.clone())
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

struct Owned {
    identity: EntryIdentity,
    mem: Shared,
    path: String,
    destination: bool,
}

impl wefton_state_ports::filesystem::RenameDestination for Owned {}

fn move_subtree(mem: &mut Mem, src: &str, dest: &str) {
    let prefix = format!("{src}/");
    let relocate = |path: &str| {
        if path == src {
            dest.to_string()
        } else {
            format!("{dest}{}", &path[src.len()..])
        }
    };
    let files: Vec<(String, Vec<u8>, u64)> = mem
        .files
        .iter()
        .filter(|(path, _)| path.starts_with(&prefix))
        .map(|(path, bytes)| {
            (
                path.clone(),
                bytes.clone(),
                mem.inodes.get(path).copied().unwrap_or(0),
            )
        })
        .collect();
    for (path, _, _) in &files {
        mem.files.remove(path);
        mem.inodes.remove(path);
    }
    for (path, bytes, ino) in files {
        let moved = relocate(&path);
        mem.inodes.insert(moved.clone(), ino);
        mem.files.insert(moved, bytes);
    }
    let mut dirs: Vec<(String, u64)> = mem
        .dirs
        .iter()
        .filter(|path| *path == src || path.starts_with(&prefix))
        .map(|path| (path.clone(), mem.inodes.get(path).copied().unwrap_or(0)))
        .collect();
    dirs.sort();
    for (path, _) in &dirs {
        mem.dirs.remove(path);
        mem.inodes.remove(path);
    }
    for (path, ino) in dirs {
        let moved = relocate(&path);
        mem.inodes.insert(moved.clone(), ino);
        mem.dirs.insert(moved);
    }
    let links: Vec<(String, String)> = mem
        .links
        .iter()
        .filter(|(path, _)| *path == src || path.starts_with(&prefix))
        .map(|(path, target)| (path.clone(), target.clone()))
        .collect();
    for (path, _) in &links {
        mem.links.remove(path);
    }
    for (path, target) in links {
        mem.links.insert(relocate(&path), target);
    }
    let mtimes: Vec<(String, SystemTime)> = mem
        .mtimes
        .iter()
        .filter(|(path, _)| *path == src || path.starts_with(&prefix))
        .map(|(path, at)| (path.clone(), *at))
        .collect();
    for (path, _) in &mtimes {
        mem.mtimes.remove(path);
    }
    for (path, at) in mtimes {
        mem.mtimes.insert(relocate(&path), at);
    }
}

impl OwnedEntry for Owned {
    fn identity(&self) -> EntryIdentity {
        self.identity.clone()
    }
    fn write(&mut self, _bytes: &[u8], _permissions: u32) -> Result<(), WeftonError> {
        Ok(())
    }
    fn rename(
        &mut self,
        _destination: &mut dyn wefton_state_ports::filesystem::RenameDestination,
    ) -> Result<(), WeftonError> {
        let mut mem = lock(&self.mem);
        let dest = mem
            .pending_destination
            .take()
            .ok_or_else(|| err(ErrorCode::IoError, "no rename destination"))?;
        move_subtree(&mut mem, &self.path, &dest);
        self.identity = mem
            .identity(&dest)
            .ok_or_else(|| err(ErrorCode::IoError, "rename vanished"))?;
        self.path = dest;
        Ok(())
    }
    fn remove(self: Box<Self>) -> Result<(), WeftonError> {
        let mut mem = lock(&self.mem);
        if self.destination {
            let prefix = format!("{}/", self.path);
            mem.files.retain(|path, _| !path.starts_with(&prefix));
            mem.dirs
                .retain(|path| path != &self.path && !path.starts_with(&prefix));
        } else {
            mem.files.remove(&self.path);
        }
        Ok(())
    }
}

struct Boundary {
    mem: Shared,
    root: String,
    identity: EntryIdentity,
}

fn unsupported<T>() -> Result<T, WeftonError> {
    Err(err(ErrorCode::Unsupported, "not used by the fake"))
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
        self.identity.clone()
    }
    fn validate_for_launch(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn lease(
        &self,
        _relative: &Path,
        _options: &LeaseOptions,
    ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        unsupported()
    }
    fn stat(&self, relative: &Path) -> Result<Option<EntryIdentity>, WeftonError> {
        Ok(lock(&self.mem).identity(&join(&self.root, relative)))
    }
    fn list(&self, relative: &Path) -> Result<Vec<PathBuf>, WeftonError> {
        let dir = join(&self.root, relative);
        let base = format!("{}/", dir.trim_end_matches('/'));
        let mem = lock(&self.mem);
        let mut names = BTreeSet::new();
        for p in mem
            .files
            .keys()
            .chain(mem.dirs.iter())
            .chain(mem.links.keys())
        {
            if let Some(rest) = p.strip_prefix(&base)
                && !rest.contains('/')
            {
                names.insert(PathBuf::from(rest));
            }
        }
        Ok(names.into_iter().collect())
    }
    fn read(&self, relative: &Path) -> Result<Vec<u8>, WeftonError> {
        let path = lock(&self.mem).resolve(&join(&self.root, relative));
        let bytes = lock(&self.mem).files.get(&path).cloned();
        bytes.ok_or_else(|| err(ErrorCode::NotFound, "no such file"))
    }
    fn create_file(
        &self,
        relative: &Path,
        bytes: &[u8],
        _permissions: u32,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        let path = join(&self.root, relative);
        let mut mem = lock(&self.mem);
        mem.put_file(&path, bytes);
        let identity = mem.identity(&path);
        identity
            .map(|i| {
                Box::new(Owned {
                    identity: i,
                    mem: self.mem.clone(),
                    path,
                    destination: false,
                }) as Box<dyn OwnedEntry>
            })
            .ok_or_else(|| err(ErrorCode::IoError, "file vanished"))
    }
    fn create_directory(&self, relative: &Path) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        let path = join(&self.root, relative);
        let mut mem = lock(&self.mem);
        mem.add_dir(&path);
        mem.pending_destination = Some(path.clone());
        let identity = mem.identity(&path);
        identity
            .map(|i| {
                Box::new(Owned {
                    identity: i,
                    mem: self.mem.clone(),
                    path,
                    destination: true,
                }) as Box<dyn OwnedEntry>
            })
            .ok_or_else(|| err(ErrorCode::IoError, "directory vanished"))
    }
    fn read_link(&self, relative: &Path) -> Result<Option<PathBuf>, WeftonError> {
        let path = join(&self.root, relative);
        let mut mem = lock(&self.mem);
        if let Some(target) = mem.flap.remove(&path) {
            mem.flap_pending.insert(path, target);
            return Ok(None);
        }
        if let Some(target) = mem.flap_pending.remove(&path) {
            mem.links.insert(path, target.clone());
            return Ok(Some(PathBuf::from(target)));
        }
        Ok(mem
            .links
            .get(&path)
            .map(|target| PathBuf::from(target.clone())))
    }
    fn create_symlink(
        &self,
        _relative: &Path,
        _target: &Path,
        _directory: bool,
    ) -> Result<(), WeftonError> {
        unsupported()
    }
    fn remove_link(&self, _relative: &Path) -> Result<(), WeftonError> {
        unsupported()
    }
    fn remove_tree(&self, relative: &Path) -> Result<(), WeftonError> {
        let path = join(&self.root, relative);
        let prefix = format!("{path}/");
        let mut mem = lock(&self.mem);
        mem.files.retain(|p, _| !p.starts_with(&prefix));
        mem.dirs.retain(|p| p != &path && !p.starts_with(&prefix));
        mem.links
            .retain(|p, _| p != &path && !p.starts_with(&prefix));
        mem.mtimes
            .retain(|p, _| p != &path && !p.starts_with(&prefix));
        Ok(())
    }
    fn acquire_owned(
        &self,
        relative: &Path,
        expected: &EntryIdentity,
        _ownership_ref: &str,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        let path = join(&self.root, relative);
        let mem = lock(&self.mem);
        match mem.identity(&path) {
            Some(identity) if identity == *expected => Ok(Box::new(Owned {
                identity,
                mem: self.mem.clone(),
                path,
                destination: false,
            })),
            _ => Err(err(ErrorCode::Forbidden, "owned entry mismatch")),
        }
    }
    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

struct Fs(Shared);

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
        path: &Path,
    ) -> Result<wefton_state_ports::filesystem::EntryStat, WeftonError> {
        let key = text_of(path);
        let mem = lock(&self.0);
        if mem.links.contains_key(&key) || mem.resolve(&key) != key {
            return Err(eunsafe());
        }
        if mem.dirs.contains(&key) {
            return Err(eunsafe());
        }
        if mem.files.contains_key(&key) {
            return mem
                .mtimes
                .get(&key)
                .copied()
                .map(|modified| wefton_state_ports::filesystem::EntryStat {
                    link_count: 1,
                    modified,
                })
                .ok_or_else(|| err(ErrorCode::NotFound, "no such path"));
        }
        Err(err(ErrorCode::NotFound, "no such path"))
    }
    fn real_path(&self, path: &Path) -> Result<PathBuf, WeftonError> {
        let key = text_of(path);
        Ok(PathBuf::from(lock(&self.0).resolve(&key)))
    }
    fn readable_dir(&self, _path: &Path) -> Result<bool, WeftonError> {
        Ok(false)
    }
    fn checked_path(
        &self,
        path: &Path,
        _allow_missing: bool,
    ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        let found = lock(&self.0).identity(&text_of(path));
        match found {
            Some(identity) => Ok(Box::new(Pin(identity))),
            None => Err(err(ErrorCode::NotFound, "no such path")),
        }
    }
    fn acquire(
        &self,
        request: &AcquisitionRequest,
    ) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
        Ok(Box::new(Boundary {
            mem: self.0.clone(),
            root: text_of(&request.registered_source),
            identity: request.authorized_identity.clone(),
        }))
    }
}

struct Store(Shared);

impl StorePort for Store {
    #[rustfmt::skip]
    fn commit_audited(&self, _changes: &[wefton_state_ports::store::AuditedChange], _obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<wefton_state_ports::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "audited commit not implemented".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audited_commit_not_implemented".to_string()))]) }) }
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        let key = (collection.to_string(), id.to_string());
        Ok(lock(&self.0).records.get(&key).cloned())
    }
    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        Ok(lock(&self.0)
            .records
            .iter()
            .filter(|((name, _), _)| name == collection)
            .map(|(_, record)| record.clone())
            .filter(|record| predicate(record))
            .collect())
    }
    fn insert(
        &self,
        collection: &str,
        record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        let key = (collection.to_string(), record.id.clone());
        let mut mem = lock(&self.0);
        if mem.records.contains_key(&key) {
            return Err(err(ErrorCode::Conflict, "record exists"));
        }
        let stored = StoredRecord {
            id: record.id.clone(),
            version: 1,
            fields: record.fields.clone(),
        };
        mem.records.insert(key, stored.clone());
        Ok(DurableCommit { value: stored })
    }
    fn update(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
        _mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        unsupported()
    }
    fn update_many(
        &self,
        _collection: &str,
        _patches: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        unsupported()
    }
    fn delete(
        &self,
        collection: &str,
        id: &str,
        _expected_version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        let key = (collection.to_string(), id.to_string());
        let removed = lock(&self.0).records.remove(&key).is_some();
        Ok(DurableCommit { value: removed })
    }
    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        unsupported()
    }
    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        unsupported()
    }
    fn acquire_file_lock(
        &self,
        _lock_file: &Path,
        _options: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        unsupported()
    }
}

struct Audit;

impl AuditPort for Audit {
    fn read_tail(
        &self,
        _limit: usize,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        unsupported()
    }
    fn read_since(
        &self,
        _after_seq: u64,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        unsupported()
    }
    fn append(
        &self,
        _event: &SanitizedAuditEvent,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditRecord, WeftonError> {
        unsupported()
    }
    fn verify(
        &self,
        _options: &AuditVerifyOptions,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditVerification, WeftonError> {
        unsupported()
    }
    fn archive(
        &self,
        _request: &AuditArchiveRequest,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditArchiveResult, WeftonError> {
        unsupported()
    }
}

struct Creds;

impl CredentialPort for Creds {
    fn save(
        &self,
        _context: &UsageLaunchContext,
        _value: &[u8],
    ) -> Result<DurableCommit<CredentialReference>, WeftonError> {
        unsupported()
    }
    fn acquire(
        &self,
        _reference: &CredentialReference,
        _context: &UsageLaunchContext,
    ) -> Result<Box<dyn CredentialLease>, WeftonError> {
        unsupported()
    }
}

struct State {
    store: Store,
    fs: Fs,
    audit: Audit,
    creds: Creds,
}

impl StatePorts for State {
    fn store(&self) -> &dyn StorePort {
        &self.store
    }
    fn audit(&self) -> &dyn AuditPort {
        &self.audit
    }
    fn filesystem(&self) -> &dyn FilesystemPort {
        &self.fs
    }
    fn credentials(&self) -> &dyn CredentialPort {
        &self.creds
    }
    fn project_store(&self, _project_id: &str) -> Result<&dyn StorePort, WeftonError> {
        unsupported()
    }
}

fn txt(text: &str) -> JsonValue {
    JsonValue::String(text.to_string())
}

fn num(n: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(n))
}

fn deadline(remaining_ms: u64) -> PlatformDeadline {
    PlatformDeadline {
        operation_id: "op".to_string(),
        phase: "packet".to_string(),
        remaining_ms,
        absolute_not_after_utc: None,
        clock_evidence: ClockEvidence::Verified,
    }
}

struct TestLease;

impl wefton_state_ports::store::object_lease::ObjectLeaseGuard for TestLease {
    fn heartbeat(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

impl wefton_state_ports::store::object_lease::ObjectLeasePort for TestLease {
    fn take(
        &self,
        _object_id: &str,
    ) -> Result<Box<dyn wefton_state_ports::store::object_lease::ObjectLeaseGuard>, WeftonError>
    {
        Ok(Box::new(TestLease))
    }
    fn liveness(
        &self,
        _object_id: &str,
    ) -> wefton_state_ports::store::object_lease::ObjectLiveness {
        wefton_state_ports::store::object_lease::ObjectLiveness::Dead
    }
}

struct World {
    mem: Shared,
    state: State,
    dir: String,
}

impl World {
    fn new() -> World {
        World::with_dir("/w/s")
    }

    fn with_dir(dir: &str) -> World {
        let mem: Shared = Arc::new(Mutex::new(Mem::default()));
        lock(&mem).add_dir(dir);
        let state = State {
            store: Store(mem.clone()),
            fs: Fs(mem.clone()),
            audit: Audit,
            creds: Creds,
        };
        World {
            mem,
            state,
            dir: dir.to_string(),
        }
    }

    fn file(&self, path: &str, bytes: &[u8]) {
        lock(&self.mem).put_file(path, bytes);
    }

    fn record(&self, collection: &str, id: &str, fields: Vec<(&str, JsonValue)>) {
        let fields = fields
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect();
        let stored = StoredRecord {
            id: id.to_string(),
            version: 1,
            fields,
        };
        let key = (collection.to_string(), id.to_string());
        lock(&self.mem).records.insert(key, stored);
    }

    fn source(&self, id: &str, path: &str, bytes: &[u8], extra: Vec<(&str, JsonValue)>) {
        self.file(path, bytes);
        let mut fields = vec![("path", txt(path))];
        fields.extend(extra);
        self.record("review_sources", id, fields);
    }

    fn snapshot(&self, review_id: &str) {
        let mut items = Vec::new();
        for (name, body) in [("a.txt", "A"), ("b.txt", "B")] {
            self.file(&format!("{}/snap/{name}", self.dir), body.as_bytes());
            let item = BTreeMap::from([
                ("path".to_string(), txt(name)),
                ("mode".to_string(), txt("100644")),
            ]);
            items.push(JsonValue::Object(item));
        }
        let fields = vec![
            ("root", txt(&format!("{}/snap", self.dir))),
            ("entries", JsonValue::Array(items)),
        ];
        self.record("review_snapshots", review_id, fields);
    }

    fn publish(&self, input: &PacketInput) -> wefton_review::review::packet::PacketRef {
        publish(input, &deadline(60_000), &self.state, &TestLease).expect("publish")
    }

    fn dispatched(&self, tag: &str, task: &str, review: &str, round: u32) -> PacketInput {
        let dir = self.dir.clone();
        self.source(
            &format!("brief-{tag}"),
            &format!("{dir}/{tag}-brief.txt"),
            b"brief text",
            vec![],
        );
        self.source(
            &format!("cons-{tag}"),
            &format!("{dir}/{tag}-cons.txt"),
            b"constraints text",
            vec![],
        );
        let bound = vec![
            ("task_id", txt(task)),
            ("request_id", txt("Q")),
            ("report_revision", num(2)),
            ("artifact_id", txt("A")),
        ];
        self.source(
            &format!("report-{tag}"),
            &format!("{dir}/{tag}-report.txt"),
            b"report text",
            bound,
        );
        self.snapshot(review);
        PacketInput::DispatchedTask {
            task_id: task.to_string(),
            request_id: "Q".to_string(),
            report_revision: 2,
            artifact_id: "A".to_string(),
            review_id: review.to_string(),
            round,
            base_commit: "c0ffee".to_string(),
            brief_ref: format!("brief-{tag}"),
            constraints_ref: format!("cons-{tag}"),
            report_ref: format!("report-{tag}"),
            prior_finding_refs: vec![],
            fix_scope_ref: None,
        }
    }

    fn task(&self, id: &str, state: &str, updated_at: &str, reviews: JsonValue) {
        self.record(
            "tasks",
            id,
            vec![
                ("state", txt(state)),
                ("updatedAt", txt(updated_at)),
                ("reviews", reviews),
            ],
        );
    }

    fn prune(&self, dry_run: bool) -> PacketRetentionReport {
        prune_review_packets(
            &self.state,
            &PacketRetentionRequest {
                roots: vec![PathBuf::from(&self.dir)],
                run_log_days: 14,
                now: now(),
                dry_run,
            },
        )
        .expect("prune")
    }

    fn packet_row(&self, id: &str) -> Option<StoredRecord> {
        self.state.store().get("review_packets", id).expect("get")
    }

    fn packet_dir(&self, id: &str) -> bool {
        lock(&self.mem)
            .dirs
            .contains(&format!("{}/packet-{id}", self.dir))
    }

    fn packet_files(&self, id: &str) -> Vec<String> {
        let prefix = format!("{}/packet-{id}/", self.dir);
        lock(&self.mem)
            .files
            .keys()
            .filter_map(|p| p.strip_prefix(&prefix))
            .map(str::to_string)
            .collect()
    }

    fn leftovers(&self) -> usize {
        let mem = lock(&self.mem);
        let files = mem.files.keys().filter(|p| p.contains("/packet-")).count();
        let dirs = mem.dirs.iter().filter(|p| p.contains("/packet-")).count();
        let records = mem
            .records
            .keys()
            .filter(|k| k.0 == "review_packets")
            .count();
        files + dirs + records
    }
}

fn pending_reviews() -> JsonValue {
    JsonValue::Array(vec![JsonValue::Object(BTreeMap::from([(
        "verdict".to_string(),
        txt("PENDING"),
    )]))])
}

fn no_reviews() -> JsonValue {
    JsonValue::Array(vec![])
}

#[test]
fn dg_packets_old_closed_removed_dir_and_row() {
    let w = World::new();
    let input = w.dispatched("t", "T", "rev-t", 1);
    w.publish(&input);
    w.task("T", "DONE", OLD_ISO, no_reviews());
    assert!(w.packet_row("rev-t-1").is_some());
    assert!(w.packet_dir("rev-t-1"));
    let report = w.prune(false);
    assert!(!report.dry_run);
    assert_eq!(report.removed_dirs.len(), 1);
    assert_eq!(report.removed_dirs[0].id, "rev-t-1");
    assert_eq!(
        report.removed_dirs[0].path,
        PathBuf::from("/w/s/packet-rev-t-1")
    );
    assert!(report.removed_rows.is_empty());
    assert!(w.packet_row("rev-t-1").is_none());
    assert!(!w.packet_dir("rev-t-1"));
    assert!(w.packet_files("rev-t-1").is_empty());
}

#[test]
fn dg_packets_cancelled_closed_removed() {
    let w = World::new();
    let input = w.dispatched("t", "T", "rev-t", 1);
    w.publish(&input);
    w.task("T", "CANCELLED", OLD_ISO, no_reviews());
    let report = w.prune(false);
    assert_eq!(report.removed_dirs.len(), 1);
    assert_eq!(report.removed_dirs[0].id, "rev-t-1");
    assert!(w.packet_row("rev-t-1").is_none());
}

#[test]
fn dg_packets_open_task_kept() {
    let w = World::new();
    let first = w.dispatched("a", "T", "rev-a", 1);
    w.publish(&first);
    let second = w.dispatched("b", "T", "rev-b", 2);
    w.publish(&second);
    w.task("T", "IN_PROGRESS", OLD_ISO, no_reviews());
    let before = w.leftovers();
    assert!(before > 0);
    let report = w.prune(false);
    assert!(report.removed_dirs.is_empty());
    assert!(report.removed_rows.is_empty());
    assert_eq!(report.kept, 2);
    assert_eq!(report.kept_by_reason.get("latest_open"), Some(&1));
    assert_eq!(report.kept_by_reason.get("open_task"), Some(&1));
    assert_eq!(w.leftovers(), before);
    assert!(w.packet_row("rev-a-1").is_some());
    assert!(w.packet_dir("rev-b-2"));
}

#[test]
fn dg_packets_recent_closed_kept() {
    let w = World::new();
    let input = w.dispatched("t", "T", "rev-t", 1);
    w.publish(&input);
    w.task("T", "DONE", NEW_ISO, no_reviews());
    let report = w.prune(false);
    assert!(report.removed_dirs.is_empty());
    assert!(report.removed_rows.is_empty());
    assert_eq!(report.kept_by_reason.get("within_limit"), Some(&1));
    assert!(w.packet_row("rev-t-1").is_some());
}

#[test]
fn dg_packets_pending_verdict_kept() {
    let w = World::new();
    let input = w.dispatched("t", "T", "rev-t", 1);
    w.publish(&input);
    w.task("T", "FAILED", OLD_ISO, pending_reviews());
    let report = w.prune(false);
    assert!(report.removed_dirs.is_empty());
    assert!(report.removed_rows.is_empty());
    assert_eq!(report.kept_by_reason.get("pending_verdict"), Some(&1));
    assert!(w.packet_row("rev-t-1").is_some());
    assert!(w.packet_dir("rev-t-1"));
}

#[test]
fn dg_packets_latest_open_review_kept_by_name() {
    let w = World::new();
    let first = w.dispatched("a", "T", "rev-a", 1);
    w.publish(&first);
    let second = w.dispatched("b", "T", "rev-b", 2);
    w.publish(&second);
    w.task("T", "REPORTED", OLD_ISO, no_reviews());
    let report = w.prune(false);
    assert!(report.removed_dirs.is_empty());
    assert_eq!(report.kept, 2);
    assert_eq!(report.kept_by_reason.get("latest_open"), Some(&1));
    assert_eq!(report.kept_by_reason.get("open_task"), Some(&1));
}

#[test]
fn dg_packets_orphan_dir_removed_when_old() {
    let w = World::new();
    let dir = "/w/s/packet-ghost-9";
    for name in ["brief.md", "worker-report.md", "diff", "constraints.md"] {
        w.file(&format!("{dir}/{name}"), b"orphan");
    }
    let paths: Vec<String> = lock(&w.mem).files.keys().cloned().collect();
    for path in paths {
        lock(&w.mem).mtimes.insert(path, days_ago(30));
    }
    lock(&w.mem).mtimes.insert(dir.to_string(), days_ago(30));
    let report = w.prune(false);
    assert_eq!(report.removed_dirs.len(), 1);
    assert_eq!(report.removed_dirs[0].id, "ghost-9");
    assert_eq!(report.removed_dirs[0].path, PathBuf::from(dir));
    assert!(!lock(&w.mem).dirs.contains(dir));
}

#[test]
fn dg_packets_orphan_dir_kept_when_recent() {
    let w = World::new();
    let dir = "/w/s/packet-ghost-9";
    for name in ["brief.md", "worker-report.md", "diff", "constraints.md"] {
        w.file(&format!("{dir}/{name}"), b"orphan");
    }
    let report = w.prune(false);
    assert!(report.removed_dirs.is_empty());
    assert_eq!(report.kept_by_reason.get("within_limit"), Some(&1));
    assert!(lock(&w.mem).dirs.contains(dir));
}

#[test]
fn dg_packets_row_without_dir_removed() {
    let w = World::new();
    let input = w.dispatched("t", "T", "rev-t", 1);
    w.publish(&input);
    w.task("T", "DONE", OLD_ISO, no_reviews());
    let dir = format!("{}/packet-rev-t-1", w.dir);
    let prefix = format!("{dir}/");
    {
        let mut mem = lock(&w.mem);
        mem.files.retain(|p, _| !p.starts_with(&prefix));
        mem.dirs.remove(&dir);
    }
    assert!(w.packet_row("rev-t-1").is_some());
    let report = w.prune(false);
    assert!(report.removed_dirs.is_empty());
    assert_eq!(report.removed_rows, vec!["rev-t-1".to_string()]);
    assert!(w.packet_row("rev-t-1").is_none());
}

#[test]
fn dg_packets_row_without_dir_open_kept() {
    let w = World::new();
    let input = w.dispatched("t", "T", "rev-t", 1);
    w.publish(&input);
    w.task("T", "REPORTED", OLD_ISO, no_reviews());
    let dir = format!("{}/packet-rev-t-1", w.dir);
    let prefix = format!("{dir}/");
    {
        let mut mem = lock(&w.mem);
        mem.files.retain(|p, _| !p.starts_with(&prefix));
        mem.dirs.remove(&dir);
    }
    let report = w.prune(false);
    assert!(report.removed_rows.is_empty());
    assert_eq!(report.kept_by_reason.get("latest_open"), Some(&1));
    assert!(w.packet_row("rev-t-1").is_some());
}

#[test]
fn dg_packets_dry_run_reports_same_lists() {
    let w = World::new();
    let input = w.dispatched("t", "T", "rev-t", 1);
    w.publish(&input);
    w.task("T", "DONE", OLD_ISO, no_reviews());
    let before = w.leftovers();
    let dry = w.prune(true);
    assert!(dry.dry_run);
    assert_eq!(dry.removed_dirs.len(), 1);
    assert_eq!(dry.removed_dirs[0].id, "rev-t-1");
    assert_eq!(w.leftovers(), before);
    assert!(w.packet_row("rev-t-1").is_some());
    assert!(w.packet_dir("rev-t-1"));
    let wet = w.prune(false);
    assert_eq!(wet.removed_dirs, dry.removed_dirs);
    assert_eq!(wet.removed_rows, dry.removed_rows);
}

#[test]
fn dg_packets_second_run_noop() {
    let w = World::new();
    let input = w.dispatched("t", "T", "rev-t", 1);
    w.publish(&input);
    w.task("T", "DONE", OLD_ISO, no_reviews());
    let first = w.prune(false);
    assert_eq!(first.removed_dirs.len(), 1);
    let second = w.prune(false);
    assert!(second.removed_dirs.is_empty());
    assert!(second.removed_rows.is_empty());
    assert_eq!(second.kept, 0);
    assert!(!second.batch_exhausted);
}

#[test]
fn dg_packets_symlink_escape_skipped() {
    let w = World::new();
    let input = w.dispatched("t", "T", "rev-t", 1);
    w.publish(&input);
    w.task("T", "DONE", OLD_ISO, no_reviews());
    w.file("/w/outside/secret.txt", b"do not touch");
    lock(&w.mem)
        .mtimes
        .insert("/w/outside/secret.txt".to_string(), days_ago(30));
    lock(&w.mem)
        .links
        .insert("/w/s/packet-evil-1".to_string(), "/w/outside".to_string());
    let report = w.prune(false);
    assert_eq!(report.kept_by_reason.get("symlink_escape"), Some(&1));
    assert_eq!(
        lock(&w.mem).files.get("/w/outside/secret.txt"),
        Some(&b"do not touch".to_vec())
    );
    assert!(lock(&w.mem).links.contains_key("/w/s/packet-evil-1"));
    assert_eq!(report.removed_dirs.len(), 1);
    assert_eq!(report.removed_dirs[0].id, "rev-t-1");
}

#[test]
fn dg_packets_cjk_space_root_old_closed_removed() {
    let w = World::with_dir("/w/包 test/s");
    let input = w.dispatched("t", "T", "rev-t", 1);
    let published = w.publish(&input);
    assert_eq!(published.path, PathBuf::from("/w/包 test/s/packet-rev-t-1"));
    w.task("T", "FAILED", OLD_ISO, no_reviews());
    let report = w.prune(false);
    assert_eq!(report.removed_dirs.len(), 1);
    assert_eq!(report.removed_dirs[0].id, "rev-t-1");
    assert!(w.packet_row("rev-t-1").is_none());
    assert!(!w.packet_dir("rev-t-1"));
}

#[test]
fn dg_packets_effective_limits_default_and_override() {
    assert_eq!(effective_run_log_days(&JsonValue::Null), 14);
    let host = JsonValue::Object(BTreeMap::from([(
        "retention".to_string(),
        JsonValue::Object(BTreeMap::from([
            ("run_log_days".to_string(), num(30)),
            (
                "host".to_string(),
                JsonValue::Object(BTreeMap::from([("run_log_days".to_string(), num(21))])),
            ),
        ])),
    )]));
    assert_eq!(effective_run_log_days(&host), 21);
    let plain = JsonValue::Object(BTreeMap::from([(
        "retention".to_string(),
        JsonValue::Object(BTreeMap::from([("run_log_days".to_string(), num(30))])),
    )]));
    assert_eq!(effective_run_log_days(&plain), 30);
    let invalid = JsonValue::Object(BTreeMap::from([(
        "retention".to_string(),
        JsonValue::Object(BTreeMap::from([("run_log_days".to_string(), num(0))])),
    )]));
    assert_eq!(effective_run_log_days(&invalid), 14);
}

#[cfg(unix)]
#[test]
fn dg_packets_real_directories_have_non_single_link_count() {
    use std::os::unix::fs::MetadataExt;
    let root = std::env::temp_dir().join(format!("dg-packets nlink 包-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("child")).expect("real directories");
    let nlink = std::fs::symlink_metadata(&root).expect("metadata").nlink();
    assert!(nlink != 1, "real directory link count is {nlink}, never 1");
    std::fs::remove_dir_all(&root).expect("cleanup");
}

#[test]
fn dg_packets_scan_bound_keeps_unpaired_rows() {
    let w = World::new();
    w.task("T", "DONE", OLD_ISO, no_reviews());
    for i in 0..4097 {
        let id = format!("bulk-{i:05}");
        lock(&w.mem).add_dir(&format!("{}/packet-{id}", w.dir));
        w.record(
            "review_packets",
            &id,
            vec![
                ("task_id", txt("T")),
                ("round", num(1)),
                ("review_id", txt("bulk")),
            ],
        );
    }
    w.record(
        "review_packets",
        "bulk-extra",
        vec![
            ("task_id", txt("T")),
            ("round", num(1)),
            ("review_id", txt("bulk")),
        ],
    );
    let report = w.prune(false);
    assert!(report.batch_exhausted);
    assert_eq!(report.removed_dirs.len(), 4096);
    assert!(report.removed_rows.is_empty());
    assert_eq!(report.kept_by_reason.get("scan_incomplete"), Some(&2));
    assert!(w.packet_row("bulk-extra").is_some());
    assert!(w.packet_row("bulk-04096").is_some());
    assert!(w.packet_dir("bulk-04096"));
}

#[test]
fn dg_packets_orphan_symlink_swap_skipped() {
    let w = World::new();
    let dir = "/w/s/packet-flap-1";
    for name in ["brief.md", "worker-report.md", "diff", "constraints.md"] {
        w.file(&format!("{dir}/{name}"), b"orphan");
    }
    let paths: Vec<String> = lock(&w.mem).files.keys().cloned().collect();
    for path in paths {
        lock(&w.mem).mtimes.insert(path, days_ago(30));
    }
    w.file("/w/outside/secret.txt", b"do not touch");

    lock(&w.mem)
        .flap
        .insert("/w/s/packet-flap-1".to_string(), "/w/outside".to_string());
    let report = w.prune(false);
    assert!(report.removed_dirs.is_empty());
    assert!(report.removed_rows.is_empty());
    assert_eq!(report.kept_by_reason.get("symlink_escape"), Some(&1));
    assert!(lock(&w.mem).dirs.contains(dir));
    assert_eq!(
        lock(&w.mem).files.get("/w/outside/secret.txt"),
        Some(&b"do not touch".to_vec())
    );
}

use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::UNIX_EPOCH;
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
use wefton_contracts::usage_records::UsageLaunchContext;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_review::review::packet::{
    PacketInput, PacketRef, no_historical_constraints_payload, no_worker_report_payload,
    packet_payload_files, publish,
};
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

const DIR: &str = "/w/s";
const SENTINEL: &str = "ghp\x5fABCDEFGHIJKLMNOPQRST0123456789";
static NULL: JsonValue = JsonValue::Null;

#[derive(Default)]
struct Mem {
    files: BTreeMap<String, Vec<u8>>,
    dirs: BTreeSet<String>,
    inodes: BTreeMap<String, u64>,
    records: BTreeMap<(String, String), StoredRecord>,
    next: u64,
    writes: usize,
    fail_write_at: Option<usize>,
    churn: bool,
    // When create_directory targets this path, plant an
    // out-of-band winner there first (another publisher's live dir) and fail
    // with EEXIST, modelling a loser that arrives after the recheck.
    plant_live_at_create: Option<String>,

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
        self.bump(path);
    }

    fn identity(&self, path: &str) -> Option<EntryIdentity> {
        let kind = if self.files.contains_key(path) {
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
        let moved = format!("{dest}/{}", &path[prefix.len()..]);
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
        let moved = if path == src {
            dest.to_string()
        } else {
            format!("{dest}{}", &path[src.len()..])
        };
        mem.inodes.insert(moved.clone(), ino);
        mem.dirs.insert(moved);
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
        let prefix = format!("{}/", join(&self.root, relative));
        let mem = lock(&self.mem);
        let names = mem
            .files
            .keys()
            .chain(mem.dirs.iter())
            .filter_map(|p| p.strip_prefix(&prefix))
            .filter(|rest| !rest.contains('/'))
            .map(PathBuf::from)
            .collect();
        Ok(names)
    }
    fn read(&self, relative: &Path) -> Result<Vec<u8>, WeftonError> {
        let path = join(&self.root, relative);
        let mut mem = lock(&self.mem);
        let bytes = mem.files.get(&path).cloned();
        let bytes = bytes.ok_or_else(|| err(ErrorCode::NotFound, "no such file"))?;
        if mem.churn {
            mem.bump(&path);
        }
        Ok(bytes)
    }
    fn create_file(
        &self,
        relative: &Path,
        bytes: &[u8],
        _permissions: u32,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        let path = join(&self.root, relative);
        let mut mem = lock(&self.mem);
        mem.writes += 1;
        if mem.fail_write_at == Some(mem.writes) {
            return Err(err(ErrorCode::IoError, "disk full"));
        }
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
        if mem.plant_live_at_create.as_deref() == Some(path.as_str()) {
            mem.plant_live_at_create = None;
            mem.add_dir(&path);
            mem.put_file(&format!("{path}/brief.md"), b"winner");
            return Err(err(ErrorCode::IoError, "directory exists"));
        }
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
    fn read_link(&self, _relative: &Path) -> Result<Option<PathBuf>, WeftonError> {
        Ok(None)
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
    fn entry_stat(&self, _path: &Path) -> Result<EntryStat, WeftonError> {
        unsupported()
    }
    fn real_path(&self, _path: &Path) -> Result<PathBuf, WeftonError> {
        unsupported()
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
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        unsupported()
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
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        unsupported()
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

fn field<'a>(rec: &'a StoredRecord, key: &str) -> &'a JsonValue {
    rec.fields.get(key).unwrap_or(&NULL)
}

fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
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

fn reason_of(refusal: &WeftonError) -> String {
    match refusal.details.get("reason") {
        Some(JsonValue::String(text)) => text.clone(),
        _ => String::new(),
    }
}

fn part_of(refusal: &WeftonError) -> String {
    match refusal.details.get("part") {
        Some(JsonValue::String(text)) => text.clone(),
        _ => String::new(),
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
}

impl World {
    fn new() -> World {
        let mem: Shared = Arc::new(Mutex::new(Mem::default()));
        let state = State {
            store: Store(mem.clone()),
            fs: Fs(mem.clone()),
            audit: Audit,
            creds: Creds,
        };
        World { mem, state }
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
        let entries = [("\u{e9}.txt", "E"), ("a.txt", "A"), ("b.txt", "B")];
        let mut items = Vec::new();
        for (name, body) in entries {
            self.file(&format!("{DIR}/snap/{name}"), body.as_bytes());
            let item = BTreeMap::from([
                ("path".to_string(), txt(name)),
                ("mode".to_string(), txt("100644")),
            ]);
            items.push(JsonValue::Object(item));
        }
        let fields = vec![
            ("root", txt(&format!("{DIR}/snap"))),
            ("entries", JsonValue::Array(items)),
        ];
        self.record("review_snapshots", review_id, fields);
    }

    fn publish(&self, input: &PacketInput) -> Result<PacketRef, WeftonError> {
        publish(input, &deadline(60_000), &self.state, &TestLease)
    }

    fn bytes(&self, path: &str) -> Option<Vec<u8>> {
        lock(&self.mem).files.get(path).cloned()
    }

    fn packet_files(&self, dir: &str) -> Vec<String> {
        let prefix = format!("{dir}/");
        let mem = lock(&self.mem);
        let names = mem.files.keys().filter_map(|p| p.strip_prefix(&prefix));
        names.map(str::to_string).collect()
    }

    fn stored(&self, id: &str) -> StoredRecord {
        let key = ("review_packets".to_string(), id.to_string());
        lock(&self.mem)
            .records
            .get(&key)
            .cloned()
            .expect("packet record stored")
    }

    fn dump(&self) -> BTreeMap<(String, String), StoredRecord> {
        lock(&self.mem).records.clone()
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

fn dispatched(w: &World, tag: &str, brief: &[u8], report: &[u8], cons: &[u8]) -> PacketInput {
    w.source(
        &format!("brief-{tag}"),
        &format!("{DIR}/{tag}-brief.txt"),
        brief,
        vec![],
    );
    w.source(
        &format!("cons-{tag}"),
        &format!("{DIR}/{tag}-cons.txt"),
        cons,
        vec![],
    );
    let bound = vec![
        ("task_id", txt("T")),
        ("request_id", txt("Q")),
        ("report_revision", num(2)),
        ("artifact_id", txt("A")),
    ];
    w.source(
        &format!("report-{tag}"),
        &format!("{DIR}/{tag}-report.txt"),
        report,
        bound,
    );
    w.snapshot(&format!("rev-{tag}"));
    PacketInput::DispatchedTask {
        task_id: "T".to_string(),
        request_id: "Q".to_string(),
        report_revision: 2,
        artifact_id: "A".to_string(),
        review_id: format!("rev-{tag}"),
        round: 1,
        base_commit: "c0ffee".to_string(),
        brief_ref: format!("brief-{tag}"),
        constraints_ref: format!("cons-{tag}"),
        report_ref: format!("report-{tag}"),
        prior_finding_refs: vec![],
        fix_scope_ref: None,
    }
}

fn standard(w: &World) -> PacketInput {
    dispatched(w, "t", b"brief text", b"report text", b"constraints text")
}

const T_DIR: &str = "/w/s/packet-rev-t-1";

fn adhoc(w: &World, brief: &[u8], cons: Option<&[u8]>) -> PacketInput {
    w.source("subject-a", &format!("{DIR}/a-subject.txt"), brief, vec![]);
    if let Some(bytes) = cons {
        w.source("cons-a", &format!("{DIR}/a-cons.txt"), bytes, vec![]);
    }
    w.snapshot("rev-a");
    PacketInput::AdhocReview {
        invocation_id: "inv-1".to_string(),
        review_id: "rev-a".to_string(),
        round: 1,
        subject_ref: "subject-a".to_string(),
        constraints_ref: cons.map_or(String::new(), |_| "cons-a".to_string()),
    }
}

const A_DIR: &str = "/w/s/packet-rev-a-1";
const L_DIR: &str = "/w/s/packet-rev-l-1";
const LEGACY_BRIEF: &[u8] = b"legacy brief text\nacceptance: x";

fn legacy(
    w: &World,
    known: bool,
    task_extra: Vec<(&str, JsonValue)>,
    constraints_ref: Option<&str>,
) -> PacketInput {
    let mut task = vec![("brief", txt("legacy brief text\nacceptance: x"))];
    task.extend(task_extra);
    w.record("tasks", "T", task);
    let mut bound = vec![("task_id", txt("T")), ("report_revision", num(1))];
    if known {
        bound.push(("request_id", txt("Q")));
        bound.push(("artifact_id", txt("A")));
    }
    w.source(
        "report-l",
        &format!("{DIR}/l-report.txt"),
        b"legacy report",
        bound,
    );
    w.snapshot("rev-l");
    PacketInput::ExistingTaskLegacy {
        task_id: "T".to_string(),
        request_id: known.then(|| "Q".to_string()),
        report_revision: 1,
        artifact_id: known.then(|| "A".to_string()),
        review_id: "rev-l".to_string(),
        round: 1,
        report_ref: "report-l".to_string(),
        constraints_ref: constraints_ref.map(str::to_string),
    }
}

fn request_time(w: &World) -> Option<&'static str> {
    let extra = vec![("filed_at_ms", num(1_700_000_000_000))];
    w.source(
        "cons-req",
        &format!("{DIR}/req-cons.txt"),
        b"request time constraints",
        extra,
    );
    Some("cons-req")
}

fn diff_lines(w: &World, dir: &str) -> Vec<String> {
    let bytes = w.bytes(&format!("{dir}/diff")).unwrap_or_default();
    let text = String::from_utf8_lossy(&bytes).into_owned();
    text.lines().map(str::to_string).collect()
}

#[test]
fn t02_packet_dispatched_four_files_hash_match() {
    let w = World::new();
    let input = standard(&w);
    let got = w.publish(&input).expect("publish");
    assert_eq!(got.path, PathBuf::from(T_DIR));
    assert_eq!(got.reference_ids, vec!["rev-t-1".to_string()]);
    let mut listed = w.packet_files(T_DIR);
    listed.sort();
    let mut want = packet_payload_files();
    want.sort();
    assert_eq!(listed, want);
    assert!(w.bytes(&format!("{T_DIR}/brief.md")) == Some(b"brief text".to_vec()));
    assert!(w.bytes(&format!("{T_DIR}/worker-report.md")) == Some(b"report text".to_vec()));
    assert!(w.bytes(&format!("{T_DIR}/constraints.md")) == Some(b"constraints text".to_vec()));
}

#[test]
fn t02_packet_constraints_cjk_crlf_byte_identical() {
    let w = World::new();
    let cons = "約束條件\r\n第二行：測試\r\n".as_bytes();
    let input = dispatched(&w, "t", b"brief text", b"report text", cons);
    w.publish(&input).expect("publish");
    let got = w.bytes(&format!("{T_DIR}/constraints.md"));
    assert!(got == Some(cons.to_vec()));
}

#[test]
fn p2_packet_record_part_hashes_sha256() {
    let w = World::new();
    let input = dispatched(&w, "t", b"abc", b"report text", b"constraints text");
    w.publish(&input).expect("publish");
    let rec = w.stored("rev-t-1");
    let hashes = match field(&rec, "part_hashes") {
        JsonValue::Object(map) => map.clone(),
        _ => BTreeMap::new(),
    };
    let keys: Vec<&str> = hashes.keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        vec!["brief.md", "constraints.md", "diff", "worker-report.md"]
    );
    for name in packet_payload_files() {
        let published = w.bytes(&format!("{T_DIR}/{name}")).unwrap_or_default();
        assert_eq!(hashes.get(&name), Some(&txt(&sha(&published))));
    }
    let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    assert_eq!(hashes.get("brief.md"), Some(&txt(abc)));
}

#[test]
fn p2_packet_filed_verdict_lines_not_stripped() {
    let w = World::new();
    let report = b"intro\nVERDICT PASS: ok\nscore: 9/10\n";
    let input = dispatched(&w, "t", b"brief text", report, b"constraints text");
    w.publish(&input).expect("publish");
    let got = w.bytes(&format!("{T_DIR}/worker-report.md"));
    assert!(got == Some(report.to_vec()));
}

#[test]
fn t02_packet_reereview_carries_prior_findings_and_scope() {
    let w = World::new();
    let mut input = standard(&w);
    if let PacketInput::DispatchedTask {
        prior_finding_refs,
        fix_scope_ref,
        ..
    } = &mut input
    {
        *prior_finding_refs = vec!["f1".to_string(), "f2".to_string()];
        *fix_scope_ref = Some("scope1".to_string());
    }
    w.publish(&input).expect("publish");
    let rec = w.stored("rev-t-1");
    let refs = JsonValue::Array(vec![txt("f1"), txt("f2")]);
    assert_eq!(field(&rec, "prior_finding_refs"), &refs);
    assert_eq!(field(&rec, "fix_scope_ref"), &txt("scope1"));
}

#[test]
fn p1_packet_initial_review_has_no_prior_refs() {
    let w = World::new();
    let input = standard(&w);
    w.publish(&input).expect("publish");
    let rec = w.stored("rev-t-1");
    assert_eq!(field(&rec, "prior_finding_refs"), &JsonValue::Array(vec![]));
    assert_eq!(field(&rec, "fix_scope_ref"), &JsonValue::Null);
}

#[test]
fn t02_packet_published_snapshot_unchanged_by_later_edit() {
    let w = World::new();
    let input = standard(&w);
    w.publish(&input).expect("publish");
    let before = w.stored("rev-t-1");
    w.file(&format!("{DIR}/t-brief.txt"), b"edited later");
    let after = w.stored("rev-t-1");
    assert!(w.bytes(&format!("{T_DIR}/brief.md")) == Some(b"brief text".to_vec()));
    assert_eq!(field(&after, "part_hashes"), field(&before, "part_hashes"));
    let hashes = match field(&after, "part_hashes") {
        JsonValue::Object(map) => map.clone(),
        _ => BTreeMap::new(),
    };
    assert_eq!(hashes.get("brief.md"), Some(&txt(&sha(b"brief text"))));
    assert_ne!(hashes.get("brief.md"), Some(&txt(&sha(b"edited later"))));
}

#[test]
fn t02_packet_secret_sentinel_blocks_all_files() {
    let w = World::new();
    let brief = format!("note {SENTINEL} end");
    let input = dispatched(
        &w,
        "t",
        brief.as_bytes(),
        b"report text",
        b"constraints text",
    );
    let refusal = w.publish(&input).expect_err("secret refused");
    assert_eq!(reason_of(&refusal), "packet_secret");
    assert_eq!(part_of(&refusal), "brief.md");
    assert_eq!(refusal.code, ErrorCode::InvalidInput);
    assert_eq!(w.leftovers(), 0);
    let mut shown = vec![refusal.message.clone()];
    for value in refusal.details.values() {
        if let JsonValue::String(text) = value {
            shown.push(text.clone());
        }
    }
    assert!(shown.iter().all(|t| !t.contains(SENTINEL)));
}

#[test]
fn b11_packet_wrong_report_mismatch_refused() {
    let w = World::new();
    let mut input = standard(&w);
    let other = vec![
        ("task_id", txt("U")),
        ("request_id", txt("Q2")),
        ("report_revision", num(2)),
        ("artifact_id", txt("A")),
    ];
    w.source(
        "report-u",
        &format!("{DIR}/u-report.txt"),
        b"U report",
        other,
    );
    let before = w.dump();
    if let PacketInput::DispatchedTask { report_ref, .. } = &mut input {
        *report_ref = "report-u".to_string();
    }
    let refusal = w.publish(&input).expect_err("mismatch refused");
    assert_eq!(reason_of(&refusal), "packet_mismatch");
    assert_eq!(part_of(&refusal), "worker-report.md");
    assert_eq!(w.leftovers(), 0);
    assert!(w.dump() == before);
}

#[test]
fn b11_packet_matching_report_publishes_after_refusal() {
    let w = World::new();
    let mut input = standard(&w);
    let other = vec![
        ("task_id", txt("U")),
        ("request_id", txt("Q2")),
        ("report_revision", num(2)),
        ("artifact_id", txt("A")),
    ];
    w.source(
        "report-u",
        &format!("{DIR}/u-report.txt"),
        b"U report",
        other,
    );
    let own = input.clone();
    if let PacketInput::DispatchedTask { report_ref, .. } = &mut input {
        *report_ref = "report-u".to_string();
    }
    let refusal = w.publish(&input).expect_err("mismatch refused");
    assert_eq!(reason_of(&refusal), "packet_mismatch");
    let got = w.publish(&own).expect("own report publishes");
    let mut listed = w.packet_files(&text_of(&got.path));
    listed.sort();
    let mut want = packet_payload_files();
    want.sort();
    assert_eq!(listed, want);
}

#[test]
fn t02_packet_changed_source_refused() {
    let w = World::new();
    let input = standard(&w);
    lock(&w.mem).churn = true;
    let refusal = w.publish(&input).expect_err("changed refused");
    assert_eq!(reason_of(&refusal), "packet_changed");
    assert_eq!(part_of(&refusal), "brief.md");
    assert_eq!(w.leftovers(), 0);
}

#[test]
fn p2_packet_deadline_expired_refused() {
    let w = World::new();
    let input = standard(&w);
    let refusal =
        publish(&input, &deadline(0), &w.state, &TestLease).expect_err("deadline refused");
    assert_eq!(reason_of(&refusal), "packet_deadline");
    assert_eq!(
        refusal.message,
        "Review packet unavailable (packet_deadline, part build). No reviewer started."
    );
    assert_eq!(w.leftovers(), 0);
}

#[test]
fn p2_packet_deadline_one_ms_publishes() {
    let w = World::new();
    let input = standard(&w);
    let got = publish(&input, &deadline(1), &w.state, &TestLease).expect("publish");
    assert_eq!(got.path, PathBuf::from(T_DIR));
}

#[test]
fn p2_packet_atomic_no_partial_dir_on_write_failure() {
    let w = World::new();
    let input = standard(&w);
    lock(&w.mem).fail_write_at = Some(3);
    let failure = w.publish(&input).expect_err("write failure");
    assert_eq!(failure.code, ErrorCode::IoError);
    assert_eq!(failure.message, "disk full");
    assert_eq!(w.leftovers(), 0);
    assert_eq!(lock(&w.mem).writes, 3);
}

#[test]
fn p2_packet_loser_keeps_the_winners_live_dir() {
    // When live appears after this call's recheck (another publisher
    // won the race), the error path must not remove live: this call never
    // put it there. Only the staged dir is ours to clean.
    let w = World::new();
    let input = standard(&w);
    lock(&w.mem).plant_live_at_create = Some(T_DIR.to_string());
    let failure = w.publish(&input).expect_err("loser fails");
    assert_eq!(failure.code, ErrorCode::IoError);
    assert_eq!(
        w.bytes(&format!("{T_DIR}/brief.md")),
        Some(b"winner".to_vec()),
        "the winner's live dir was removed"
    );
    let staged_left: Vec<_> = lock(&w.mem)
        .dirs
        .iter()
        .filter(|p| p.contains(".staged-"))
        .cloned()
        .collect();
    assert!(staged_left.is_empty(), "staged left: {staged_left:?}");
}

#[test]
fn p2_packet_republish_same_round_refused() {
    let w = World::new();
    let input = standard(&w);
    w.publish(&input).expect("first publish");
    let again = w.publish(&input).expect_err("second publish refused");
    assert_eq!(again.code, ErrorCode::Conflict);
    assert_eq!(
        again.message,
        "packet already published for this review round"
    );
}

#[test]
fn p2_packet_blank_brief_ref_missing() {
    let w = World::new();
    let mut input = standard(&w);
    if let PacketInput::DispatchedTask { brief_ref, .. } = &mut input {
        *brief_ref = "  ".to_string();
    }
    let refusal = w.publish(&input).expect_err("blank ref refused");
    assert_eq!(reason_of(&refusal), "packet_missing");
    assert_eq!(part_of(&refusal), "brief.md");
    assert_eq!(w.leftovers(), 0);
}

#[test]
fn p2_packet_unknown_report_ref_missing() {
    let w = World::new();
    let mut input = standard(&w);
    if let PacketInput::DispatchedTask { report_ref, .. } = &mut input {
        *report_ref = "report-nope".to_string();
    }
    let refusal = w.publish(&input).expect_err("unknown ref refused");
    assert_eq!(reason_of(&refusal), "packet_missing");
    assert_eq!(part_of(&refusal), "worker-report.md");
    assert_eq!(w.leftovers(), 0);
}

#[test]
fn p2_packet_round_zero_publishes() {
    let w = World::new();
    let mut input = standard(&w);
    if let PacketInput::DispatchedTask { round, .. } = &mut input {
        *round = 0;
    }
    let got = w.publish(&input).expect("publish");
    assert_eq!(got.path, PathBuf::from("/w/s/packet-rev-t-0"));
    assert_eq!(field(&w.stored("rev-t-0"), "round"), &num(0));
}

#[test]
fn p1_packet_adhoc_null_lineage_record() {
    let w = World::new();
    let input = adhoc(&w, b"subject bytes", Some(b"filed constraints"));
    w.publish(&input).expect("publish");
    let rec = w.stored("rev-a-1");
    assert_eq!(field(&rec, "kind"), &txt("adhoc_review"));
    assert_eq!(field(&rec, "invocation_id"), &txt("inv-1"));
    assert_eq!(field(&rec, "task_id"), &JsonValue::Null);
    assert_eq!(field(&rec, "request_id"), &JsonValue::Null);
    assert_eq!(field(&rec, "report_revision"), &JsonValue::Null);
    assert_eq!(field(&rec, "base_commit"), &JsonValue::Null);
    assert_eq!(field(&rec, "absence_reason"), &txt("adhoc_no_dispatch"));
}

#[test]
fn p2_packet_adhoc_absent_report_bytes() {
    let w = World::new();
    let input = adhoc(&w, b"subject bytes", Some(b"filed constraints"));
    w.publish(&input).expect("publish");
    let got = w.bytes(&format!("{A_DIR}/worker-report.md"));
    assert!(got == Some(b"NO_WORKER_REPORT: adhoc_review\n".to_vec()));
    assert!(got == Some(no_worker_report_payload()));
}

#[test]
fn p2_packet_adhoc_brief_and_constraints_filed() {
    let w = World::new();
    let input = adhoc(&w, b"subject bytes", Some(b"filed constraints"));
    w.publish(&input).expect("publish");
    assert!(w.bytes(&format!("{A_DIR}/brief.md")) == Some(b"subject bytes".to_vec()));
    assert!(w.bytes(&format!("{A_DIR}/constraints.md")) == Some(b"filed constraints".to_vec()));
}

#[test]
fn p2_packet_adhoc_empty_constraints_when_none_filed() {
    let w = World::new();
    let input = adhoc(&w, b"subject bytes", None);
    w.publish(&input).expect("publish");
    assert!(w.bytes(&format!("{A_DIR}/constraints.md")) == Some(Vec::new()));
}

#[test]
fn p2_packet_adhoc_diff_snapshot_header() {
    let w = World::new();
    let input = adhoc(&w, b"subject bytes", Some(b"filed constraints"));
    w.publish(&input).expect("publish");
    let lines = diff_lines(&w, A_DIR);
    assert_eq!(lines.len(), 4);
    assert_eq!(
        lines[0],
        "SNAPSHOT_NO_BASE absence_reason=adhoc_no_dispatch"
    );
    assert!(lines[1].starts_with("a.txt\t100644\t"));
    assert!(lines[2].starts_with("b.txt\t100644\t"));
    assert!(lines[3].starts_with("\u{e9}.txt\t100644\t"));
}

#[test]
fn p1_packet_legacy_null_base_with_reason() {
    let w = World::new();
    let input = legacy(&w, true, vec![], None);
    w.publish(&input).expect("publish");
    let rec = w.stored("rev-l-1");
    assert_eq!(field(&rec, "base_commit"), &JsonValue::Null);
    assert_eq!(field(&rec, "absence_reason"), &txt("no_git_or_pre_capture"));
    let lines = diff_lines(&w, L_DIR);
    assert_eq!(
        lines[0],
        "SNAPSHOT_NO_BASE absence_reason=no_git_or_pre_capture"
    );
}

#[test]
fn p2_packet_legacy_brief_source_task_filing() {
    let w = World::new();
    let input = legacy(&w, true, vec![], None);
    w.publish(&input).expect("publish");
    assert!(w.bytes(&format!("{L_DIR}/brief.md")) == Some(LEGACY_BRIEF.to_vec()));
    assert_eq!(
        field(&w.stored("rev-l-1"), "brief_source"),
        &txt("legacy_task_filing")
    );
}

#[test]
fn p2_packet_legacy_constraints_original_filing() {
    let w = World::new();
    w.file(&format!("{DIR}/orig-cons.txt"), b"original constraints");
    let extra = vec![("constraints_path", txt(&format!("{DIR}/orig-cons.txt")))];
    let input = legacy(&w, true, extra, request_time(&w));
    w.publish(&input).expect("publish");
    let got = w.bytes(&format!("{L_DIR}/constraints.md"));
    assert!(got == Some(b"original constraints".to_vec()));
    let rec = w.stored("rev-l-1");
    assert_eq!(
        field(&rec, "constraints_source"),
        &txt("legacy_constraints_filing")
    );
    assert_eq!(field(&rec, "constraints_filed_at_ms"), &JsonValue::Null);
}

#[test]
fn p2_packet_legacy_constraints_request_time_filing() {
    let w = World::new();
    let input = legacy(&w, true, vec![], request_time(&w));
    w.publish(&input).expect("publish");
    let got = w.bytes(&format!("{L_DIR}/constraints.md"));
    assert!(got == Some(b"request time constraints".to_vec()));
    let rec = w.stored("rev-l-1");
    assert_eq!(
        field(&rec, "constraints_source"),
        &txt("request_time_filing")
    );
    assert_eq!(
        field(&rec, "constraints_filed_at_ms"),
        &num(1_700_000_000_000)
    );
}

#[test]
fn t02_packet_legacy_canonical_constraints_absence() {
    let w = World::new();
    let input = legacy(&w, true, vec![], None);
    w.publish(&input).expect("publish");
    let got = w.bytes(&format!("{L_DIR}/constraints.md"));
    let canonical = b"NO_HISTORICAL_CONSTRAINTS_CAPTURED: existing_task_legacy\n".to_vec();
    assert!(got == Some(canonical));
    assert!(got == Some(no_historical_constraints_payload()));
    let rec = w.stored("rev-l-1");
    assert_eq!(field(&rec, "constraints_source"), &txt("canonical_absence"));
    assert_eq!(
        field(&rec, "constraints_absence_reason"),
        &txt("no_historical_constraints_captured")
    );
    assert_eq!(
        field(&rec, "historical_constraints_captured"),
        &JsonValue::Bool(false)
    );
}

#[test]
fn t02_packet_legacy_lost_constraints_missing_refused() {
    let w = World::new();
    let extra = vec![
        ("constraints_artifact_id", txt("art-c")),
        ("constraints_sha256", txt(&sha(b"lost bytes"))),
    ];
    let input = legacy(&w, true, extra, request_time(&w));
    let refusal = w.publish(&input).expect_err("lost constraints refused");
    assert_eq!(reason_of(&refusal), "packet_missing");
    assert_eq!(part_of(&refusal), "constraints.md");
    assert_eq!(w.leftovers(), 0);
}

#[test]
fn t02_packet_legacy_lost_constraints_hash_mismatch() {
    let w = World::new();
    w.file(&format!("{DIR}/orig-cons.txt"), b"original constraints");
    let extra = vec![
        ("constraints_path", txt(&format!("{DIR}/orig-cons.txt"))),
        ("constraints_sha256", txt(&sha(b"other bytes"))),
    ];
    let input = legacy(&w, true, extra, request_time(&w));
    let refusal = w.publish(&input).expect_err("hash mismatch refused");
    assert_eq!(reason_of(&refusal), "packet_missing");
    assert_eq!(part_of(&refusal), "constraints.md");
    assert_eq!(w.leftovers(), 0);
}

#[test]
fn t02_packet_legacy_report_missing_refused() {
    let w = World::new();
    let input = legacy(&w, true, vec![], None);
    lock(&w.mem).files.remove(&format!("{DIR}/l-report.txt"));
    let refusal = w.publish(&input).expect_err("report missing refused");
    assert_eq!(reason_of(&refusal), "packet_missing");
    assert_eq!(part_of(&refusal), "worker-report.md");
    assert_eq!(w.leftovers(), 0);
}

#[test]
fn p1_packet_legacy_artifact_unknown_allowed() {
    let w = World::new();
    let input = legacy(&w, false, vec![], None);
    w.publish(&input).expect("publish");
    let rec = w.stored("rev-l-1");
    assert_eq!(field(&rec, "artifact_id"), &JsonValue::Null);
    assert_eq!(field(&rec, "request_id"), &JsonValue::Null);
}

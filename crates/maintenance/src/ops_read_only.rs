use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::audit::{AuditPort, AuditRecord};
use wefton_state_ports::credentials::CredentialPort;
use wefton_state_ports::filesystem::FilesystemPort;
use wefton_state_ports::store::{StatePorts, StorePort};

pub fn dry_run_refusal(operation: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Forbidden,
        message: format!(
            "dry-run read-only store refused {operation} / 試運行唯讀儲存已拒絕：{operation}"
        ),
        details: BTreeMap::from([
            (
                "reason".into(),
                JsonValue::String("dry_run_read_only".into()),
            ),
            ("operation".into(), JsonValue::String(operation.into())),
        ]),
    }
}

enum StoreSource {
    Direct(Arc<dyn StorePort>),
    Root(Arc<dyn StatePorts>),
    Project(Arc<dyn StatePorts>, String),
}

pub struct ReadOnlyStore {
    source: StoreSource,
}

impl ReadOnlyStore {
    pub fn from_store(store: Arc<dyn StorePort>) -> Self {
        Self {
            source: StoreSource::Direct(store),
        }
    }

    fn root(state: Arc<dyn StatePorts>) -> Self {
        Self {
            source: StoreSource::Root(state),
        }
    }

    fn project(state: Arc<dyn StatePorts>, project_id: String) -> Self {
        Self {
            source: StoreSource::Project(state, project_id),
        }
    }

    fn with_store<R>(
        &self,
        read: impl FnOnce(&dyn StorePort) -> Result<R, WeftonError>,
    ) -> Result<R, WeftonError> {
        match &self.source {
            StoreSource::Direct(store) => read(store.as_ref()),
            StoreSource::Root(state) => read(state.store()),
            StoreSource::Project(state, id) => read(state.project_store(id)?),
        }
    }

    pub fn get(
        &self,
        collection: &str,
        id: &str,
    ) -> Result<Option<wefton_state_ports::store::StoredRecord>, WeftonError> {
        self.with_store(|store| store.get(collection, id))
    }

    pub fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
    ) -> Result<Vec<wefton_state_ports::store::StoredRecord>, WeftonError> {
        self.with_store(|store| store.list(collection, predicate))
    }
}

impl StorePort for ReadOnlyStore {
    fn data_root(&self) -> Option<&std::path::Path> {
        match &self.source {
            StoreSource::Direct(store) => store.data_root(),
            StoreSource::Root(state) | StoreSource::Project(state, _) => state.store().data_root(),
        }
    }

    fn reservation_timer(&self) -> Option<Arc<dyn wefton_state_ports::store::reservation::Timer>> {
        self.with_store(|store| Ok(store.reservation_timer()))
            .ok()
            .flatten()
    }
    fn get(
        &self,
        collection: &str,
        id: &str,
    ) -> Result<Option<wefton_state_ports::store::StoredRecord>, WeftonError> {
        ReadOnlyStore::get(self, collection, id)
    }
    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
    ) -> Result<Vec<wefton_state_ports::store::StoredRecord>, WeftonError> {
        ReadOnlyStore::list(self, collection, predicate)
    }
    fn list_bounded(
        &self,
        collection: &str,
        predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
        max_matches: usize,
        max_scanned: usize,
    ) -> Result<
        wefton_state_ports::store::Bounded<Vec<wefton_state_ports::store::StoredRecord>>,
        WeftonError,
    > {
        self.with_store(|store| store.list_bounded(collection, predicate, max_matches, max_scanned))
    }
    fn list_page(
        &self,
        collection: &str,
        after: &str,
        limit: usize,
    ) -> Result<Vec<wefton_state_ports::store::StoredRecord>, WeftonError> {
        self.with_store(|store| store.list_page(collection, after, limit))
    }
    fn list_ids(
        &self,
        collection: &str,
        ids: &std::collections::HashSet<&str>,
    ) -> Result<Vec<wefton_state_ports::store::StoredRecord>, WeftonError> {
        self.with_store(|store| store.list_ids(collection, ids))
    }
    fn insert(
        &self,
        _collection: &str,
        _record: &wefton_state_ports::store::InsertRecord,
    ) -> Result<
        wefton_state_ports::store::DurableCommit<wefton_state_ports::store::StoredRecord>,
        WeftonError,
    > {
        Err(dry_run_refusal("insert"))
    }
    fn update(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
        _mutator: &mut dyn FnMut(
            &mut wefton_state_ports::store::StoredRecord,
        ) -> Result<
            Option<wefton_state_ports::store::StoredRecord>,
            WeftonError,
        >,
    ) -> Result<
        wefton_state_ports::store::DurableCommit<wefton_state_ports::store::StoredRecord>,
        WeftonError,
    > {
        Err(dry_run_refusal("update"))
    }
    fn update_many(
        &self,
        _collection: &str,
        _patches: &[wefton_state_ports::store::VersionedPatch],
    ) -> Result<
        wefton_state_ports::store::DurableCommit<Vec<wefton_state_ports::store::StoredRecord>>,
        WeftonError,
    > {
        Err(dry_run_refusal("update_many"))
    }
    fn delete(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
    ) -> Result<wefton_state_ports::store::DurableCommit<bool>, WeftonError> {
        Err(dry_run_refusal("delete"))
    }
    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        Err(dry_run_refusal("prune"))
    }
    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(
            &wefton_state_ports::store::StoredRecord,
        )
            -> Result<wefton_state_ports::store::InsertRecord, WeftonError>,
    ) -> Result<wefton_state_ports::store::DurableCommit<Vec<String>>, WeftonError> {
        Err(dry_run_refusal("archive_and_prune"))
    }
    fn commit_batch(
        &self,
        _changes: &[wefton_state_ports::store::AuditedChange],
    ) -> Result<wefton_state_ports::store::DurableCommit<()>, WeftonError> {
        Err(dry_run_refusal("commit_batch"))
    }
    fn commit_audited(
        &self,
        _changes: &[wefton_state_ports::store::AuditedChange],
        _obligations: &[wefton_state_ports::store::AuditObligation],
    ) -> Result<wefton_state_ports::store::DurableCommit<()>, WeftonError> {
        Err(dry_run_refusal("commit_audited"))
    }
    fn commit_audited_at_head(
        &self,
        _changes: &[wefton_state_ports::store::AuditedChange],
        _obligations: &[wefton_state_ports::store::AuditObligation],
    ) -> Result<wefton_state_ports::store::DurableCommit<()>, WeftonError> {
        Err(dry_run_refusal("commit_audited_at_head"))
    }
    fn acquire_file_lock(
        &self,
        _lock_file: &std::path::Path,
        _options: &wefton_state_ports::store::LockOptions,
    ) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
        Err(dry_run_refusal("acquire_file_lock"))
    }
    fn visit(
        &self,
        collection: &str,
        visitor: &mut dyn FnMut(
            &wefton_state_ports::store::StoredRecord,
        ) -> Result<(), WeftonError>,
    ) -> Result<(), WeftonError> {
        self.with_store(|store| store.visit(collection, visitor))
    }
}

pub struct ReadOnlyAudit {
    inner: Arc<dyn StatePorts>,
}

impl AuditPort for ReadOnlyAudit {
    fn read_tail(
        &self,
        limit: usize,
        on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        self.inner.audit().read_tail(limit, on_read)
    }
    fn read_since(
        &self,
        after_seq: u64,
        on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        self.inner.audit().read_since(after_seq, on_read)
    }
    fn read_actions(
        &self,
        actions: &[&str],
        on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        self.inner.audit().read_actions(actions, on_read)
    }
    fn append(
        &self,
        _event: &wefton_state_ports::audit::SanitizedAuditEvent,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditRecord, WeftonError> {
        Err(dry_run_refusal("audit_append"))
    }
    fn verify(
        &self,
        options: &wefton_state_ports::audit::AuditVerifyOptions,
        on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditVerification, WeftonError> {
        self.inner.audit().verify(options, on_read)
    }
    fn archive(
        &self,
        _request: &wefton_state_ports::audit::AuditArchiveRequest,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditArchiveResult, WeftonError> {
        Err(dry_run_refusal("audit_archive"))
    }
}

pub struct ReadOnlyCredentials;

impl CredentialPort for ReadOnlyCredentials {
    fn save(
        &self,
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
        _value: &[u8],
    ) -> Result<
        wefton_state_ports::store::DurableCommit<
            wefton_state_ports::credentials::CredentialReference,
        >,
        WeftonError,
    > {
        Err(dry_run_refusal("credential_save"))
    }
    fn acquire(
        &self,
        _reference: &wefton_state_ports::credentials::CredentialReference,
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
    ) -> Result<Box<dyn wefton_state_ports::credentials::CredentialLease>, WeftonError> {
        Err(dry_run_refusal("credential_acquire"))
    }
}

pub struct ReadOnlyFilesystem {
    inner: Arc<dyn StatePorts>,
}

impl FilesystemPort for ReadOnlyFilesystem {
    fn credential_file_metadata(
        &self,
        path: &std::path::Path,
    ) -> Result<wefton_state_ports::filesystem::CredentialFileMetadata, WeftonError> {
        self.inner.filesystem().credential_file_metadata(path)
    }
    fn entry_stat(
        &self,
        path: &std::path::Path,
    ) -> Result<wefton_state_ports::filesystem::EntryStat, WeftonError> {
        self.inner.filesystem().entry_stat(path)
    }
    fn entry_stat_with_len(
        &self,
        path: &std::path::Path,
    ) -> Result<(wefton_state_ports::filesystem::EntryStat, u64), WeftonError> {
        self.inner.filesystem().entry_stat_with_len(path)
    }
    fn bound_data_root(&self) -> Result<std::path::PathBuf, WeftonError> {
        self.inner.filesystem().bound_data_root()
    }
    fn real_path(&self, path: &std::path::Path) -> Result<std::path::PathBuf, WeftonError> {
        self.inner.filesystem().real_path(path)
    }
    fn probe_path(
        &self,
        path: &std::path::Path,
    ) -> Result<Option<(std::path::PathBuf, bool)>, WeftonError> {
        self.inner.filesystem().probe_path(path)
    }
    fn readable_dir(&self, path: &std::path::Path) -> Result<bool, WeftonError> {
        self.inner.filesystem().readable_dir(path)
    }
    fn checked_path(
        &self,
        path: &std::path::Path,
        allow_missing: bool,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::PinnedEntry>, WeftonError> {
        self.inner.filesystem().checked_path(path, allow_missing)
    }
    fn acquire(
        &self,
        request: &wefton_state_ports::filesystem::AcquisitionRequest,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>, WeftonError> {
        Ok(Box::new(ReadOnlyBoundary {
            inner: self.inner.filesystem().acquire(request)?,
        }))
    }
    fn allocate_disposable_copy(
        &self,
        _source: &wefton_state_ports::filesystem::AcquisitionRequest,
        _cwd: &std::path::Path,
        _parent: &std::path::Path,
    ) -> Result<wefton_state_ports::filesystem::DisposableCopy, WeftonError> {
        Err(dry_run_refusal("allocate_disposable_copy"))
    }
    fn disk_space(&self, path: &std::path::Path) -> Result<(u64, u64), WeftonError> {
        self.inner.filesystem().disk_space(path)
    }
}

pub struct ReadOnlyBoundary {
    inner: Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>,
}

impl wefton_state_ports::filesystem::FilesystemBoundary for ReadOnlyBoundary {
    fn identity(&self) -> wefton_state_ports::filesystem::EntryIdentity {
        self.inner.identity()
    }
    fn validate_for_launch(&self) -> Result<(), WeftonError> {
        self.inner.validate_for_launch()
    }
    fn lease(
        &self,
        relative: &std::path::Path,
        options: &wefton_state_ports::filesystem::LeaseOptions,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::PinnedEntry>, WeftonError> {
        self.inner.lease(relative, options)
    }
    fn stat(
        &self,
        relative: &std::path::Path,
    ) -> Result<Option<wefton_state_ports::filesystem::EntryIdentity>, WeftonError> {
        self.inner.stat(relative)
    }
    fn list(&self, relative: &std::path::Path) -> Result<Vec<std::path::PathBuf>, WeftonError> {
        self.inner.list(relative)
    }
    fn list_entries(
        &self,
        relative: &std::path::Path,
    ) -> Result<Vec<wefton_state_ports::filesystem::ListedEntry>, WeftonError> {
        self.inner.list_entries(relative)
    }
    fn read(&self, relative: &std::path::Path) -> Result<Vec<u8>, WeftonError> {
        self.inner.read(relative)
    }
    fn read_bounded(
        &self,
        relative: &std::path::Path,
        max_bytes: usize,
    ) -> Result<Vec<u8>, WeftonError> {
        self.inner.read_bounded(relative, max_bytes)
    }
    fn read_logs_bounded(
        &self,
        relative: &std::path::Path,
        max_bytes: usize,
        max_runs: usize,
        timeout: std::time::Duration,
    ) -> Result<Option<(Vec<u8>, bool)>, WeftonError> {
        self.inner
            .read_logs_bounded(relative, max_bytes, max_runs, timeout)
    }
    fn create_file(
        &self,
        _relative: &std::path::Path,
        _bytes: &[u8],
        _permissions: u32,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::OwnedEntry>, WeftonError> {
        Err(dry_run_refusal("create_file"))
    }
    fn replace_log_bounded(
        &self,
        _relative: &std::path::Path,
        _bytes: &[u8],
        _truncated: bool,
        _job_bytes: usize,
        _max_runs: usize,
        _timeout: std::time::Duration,
    ) -> Result<(), WeftonError> {
        Err(dry_run_refusal("replace_log_bounded"))
    }
    fn create_directory(
        &self,
        _relative: &std::path::Path,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::OwnedEntry>, WeftonError> {
        Err(dry_run_refusal("create_directory"))
    }
    fn create_private_directory(
        &self,
        _relative: &std::path::Path,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::OwnedEntry>, WeftonError> {
        Err(dry_run_refusal("create_private_directory"))
    }
    fn restrict_directory_to_owner(&self, _relative: &std::path::Path) -> Result<(), WeftonError> {
        Err(dry_run_refusal("restrict_directory_to_owner"))
    }
    fn read_link(
        &self,
        relative: &std::path::Path,
    ) -> Result<Option<std::path::PathBuf>, WeftonError> {
        self.inner.read_link(relative)
    }
    fn create_symlink(
        &self,
        _relative: &std::path::Path,
        _target: &std::path::Path,
        _directory: bool,
    ) -> Result<(), WeftonError> {
        Err(dry_run_refusal("create_symlink"))
    }
    fn remove_link(&self, _relative: &std::path::Path) -> Result<(), WeftonError> {
        Err(dry_run_refusal("remove_link"))
    }
    fn remove_tree(&self, _relative: &std::path::Path) -> Result<(), WeftonError> {
        Err(dry_run_refusal("remove_tree"))
    }
    fn remove_tree_expect(
        &self,
        _relative: &std::path::Path,
        _expected: &wefton_state_ports::filesystem::EntryIdentity,
    ) -> Result<bool, WeftonError> {
        Err(dry_run_refusal("remove_tree_expect"))
    }
    fn acquire_owned(
        &self,
        _relative: &std::path::Path,
        _expected: &wefton_state_ports::filesystem::EntryIdentity,
        _ownership_ref: &str,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::OwnedEntry>, WeftonError> {
        Err(dry_run_refusal("acquire_owned"))
    }
    fn new_child_destination(
        &self,
        _relative: &std::path::Path,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::RenameDestination>, WeftonError> {
        Err(dry_run_refusal("new_child_destination"))
    }
    fn list_entries_bounded(
        &self,
        relative: &std::path::Path,
        max_entries: usize,
        max_name_bytes: usize,
    ) -> Result<Vec<wefton_state_ports::filesystem::ListedEntry>, WeftonError> {
        self.inner
            .list_entries_bounded(relative, max_entries, max_name_bytes)
    }
    fn list_file_metadata_bounded(
        &self,
        relative: &std::path::Path,
        max_entries: usize,
        max_name_bytes: usize,
        time_budget: std::time::Duration,
    ) -> Result<wefton_state_ports::filesystem::ListedFiles, WeftonError> {
        self.inner
            .list_file_metadata_bounded(relative, max_entries, max_name_bytes, time_budget)
    }
    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        self.inner.close()
    }
    fn file_mode(
        &self,
        relative: &std::path::Path,
        expected: &wefton_state_ports::filesystem::EntryIdentity,
    ) -> Result<u32, WeftonError> {
        self.inner.file_mode(relative, expected)
    }
}

pub struct ReadOnlyStatePorts {
    inner: Arc<dyn StatePorts>,
    store: ReadOnlyStore,
    audit: ReadOnlyAudit,
    filesystem: ReadOnlyFilesystem,
    credentials: ReadOnlyCredentials,
    projects: Mutex<BTreeMap<String, &'static ReadOnlyStore>>,
}

impl ReadOnlyStatePorts {
    pub fn new(inner: Arc<dyn StatePorts>) -> Self {
        Self {
            store: ReadOnlyStore::root(inner.clone()),
            audit: ReadOnlyAudit {
                inner: inner.clone(),
            },
            filesystem: ReadOnlyFilesystem {
                inner: inner.clone(),
            },
            credentials: ReadOnlyCredentials,
            projects: Mutex::new(BTreeMap::new()),
            inner,
        }
    }
}

impl StatePorts for ReadOnlyStatePorts {
    fn is_read_only(&self) -> bool {
        true
    }
    fn store(&self) -> &dyn StorePort {
        &self.store
    }
    fn audit(&self) -> &dyn AuditPort {
        &self.audit
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        &self.filesystem
    }
    fn credentials(&self) -> &dyn CredentialPort {
        &self.credentials
    }
    fn project_store(&self, project_id: &str) -> Result<&dyn StorePort, WeftonError> {
        self.inner.project_store(project_id)?;
        let mut projects = self.projects.lock().unwrap();

        let view = projects.entry(project_id.to_string()).or_insert_with(|| {
            Box::leak(Box::new(ReadOnlyStore::project(
                self.inner.clone(),
                project_id.to_string(),
            ))) as &'static ReadOnlyStore
        });
        Ok(*view)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use wefton_state_ports::store::{DurableCommit, InsertRecord, StoredRecord};

    struct FakeStore {
        writes: AtomicUsize,
    }

    impl StorePort for FakeStore {
        fn get(&self, _collection: &str, _id: &str) -> Result<Option<StoredRecord>, WeftonError> {
            Ok(Some(StoredRecord {
                id: "r1".into(),
                version: 1,
                fields: BTreeMap::new(),
            }))
        }
        fn list(
            &self,
            _collection: &str,
            _predicate: &dyn Fn(&StoredRecord) -> bool,
        ) -> Result<Vec<StoredRecord>, WeftonError> {
            Ok(Vec::new())
        }
        fn insert(
            &self,
            _collection: &str,
            record: &InsertRecord,
        ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
            self.writes.fetch_add(1, Ordering::SeqCst);
            Ok(DurableCommit {
                value: StoredRecord {
                    id: record.id.clone(),
                    version: 1,
                    fields: record.fields.clone(),
                },
            })
        }
        fn update(
            &self,
            _collection: &str,
            _id: &str,
            _expected_version: Option<u64>,
            _mutator: &mut dyn FnMut(
                &mut StoredRecord,
            ) -> Result<Option<StoredRecord>, WeftonError>,
        ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
            self.writes.fetch_add(1, Ordering::SeqCst);
            Err(dry_run_refusal("fake"))
        }
        fn update_many(
            &self,
            _collection: &str,
            _patches: &[wefton_state_ports::store::VersionedPatch],
        ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
            self.writes.fetch_add(1, Ordering::SeqCst);
            Err(dry_run_refusal("fake"))
        }
        fn delete(
            &self,
            _collection: &str,
            _id: &str,
            _expected_version: Option<u64>,
        ) -> Result<DurableCommit<bool>, WeftonError> {
            self.writes.fetch_add(1, Ordering::SeqCst);
            Err(dry_run_refusal("fake"))
        }
        fn prune(
            &self,
            _collection: &str,
            _predicate: &dyn Fn(&StoredRecord) -> bool,
            _dry_run: bool,
        ) -> Result<Vec<String>, WeftonError> {
            self.writes.fetch_add(1, Ordering::SeqCst);
            Err(dry_run_refusal("fake"))
        }
        fn archive_and_prune(
            &self,
            _collection: &str,
            _archive_collection: &str,
            _predicate: &dyn Fn(&StoredRecord) -> bool,
            _summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
        ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
            self.writes.fetch_add(1, Ordering::SeqCst);
            Err(dry_run_refusal("fake"))
        }
        fn commit_audited(
            &self,
            _changes: &[wefton_state_ports::store::AuditedChange],
            _obligations: &[wefton_state_ports::store::AuditObligation],
        ) -> Result<DurableCommit<()>, WeftonError> {
            self.writes.fetch_add(1, Ordering::SeqCst);
            Err(dry_run_refusal("fake"))
        }
        fn acquire_file_lock(
            &self,
            _lock_file: &std::path::Path,
            _options: &wefton_state_ports::store::LockOptions,
        ) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
            self.writes.fetch_add(1, Ordering::SeqCst);
            Err(dry_run_refusal("fake"))
        }
    }

    #[test]
    fn read_only_store_reads_and_refuses_every_write() {
        let fake = Arc::new(FakeStore {
            writes: AtomicUsize::new(0),
        });
        let view = ReadOnlyStore::from_store(fake.clone());
        assert_eq!(
            ReadOnlyStore::get(&view, "c", "r1").unwrap().unwrap().id,
            "r1"
        );
        let insert = StorePort::insert(
            &view,
            "c",
            &InsertRecord {
                id: "x".into(),
                fields: BTreeMap::new(),
            },
        )
        .unwrap_err();
        assert_eq!(insert.code, ErrorCode::Forbidden);
        assert_eq!(
            insert.details.get("reason"),
            Some(&JsonValue::String("dry_run_read_only".into()))
        );
        let lock = StorePort::acquire_file_lock(
            &view,
            std::path::Path::new("maintenance.lock"),
            &wefton_state_ports::store::default_lock_options(),
        )
        .err()
        .unwrap();
        assert_eq!(
            lock.details.get("reason"),
            Some(&JsonValue::String("dry_run_read_only".into()))
        );
        assert_eq!(
            fake.writes.load(Ordering::SeqCst),
            0,
            "no write reached the real store"
        );
    }
}

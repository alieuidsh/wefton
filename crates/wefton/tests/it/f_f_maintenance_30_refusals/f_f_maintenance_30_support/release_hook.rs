use super::{Arc, WeftonError};

/// One-shot hook fired when a wrapped maintenance lock is released,
/// after the real release: the hooked caller runs a second due-check at
/// exactly the release-to-index point, with no sleeps and no timing
/// dependence.
pub type ReleaseHook = Box<dyn FnOnce() + Send>;

struct ReleaseHookLock {
    inner: Box<dyn wefton_state_ports::store::AdvisoryLock>,
    hook: Arc<std::sync::Mutex<Option<ReleaseHook>>>,
}

impl wefton_state_ports::store::AdvisoryLock for ReleaseHookLock {
    fn touch(&self) -> Result<(), WeftonError> {
        self.inner.touch()
    }
    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        let this = *self;
        this.inner.release()?;
        if let Some(hook) = this.hook.lock().unwrap().take() {
            hook();
        }
        Ok(())
    }
}

struct ReleaseHookStore {
    inner: Arc<dyn wefton_state_ports::store::StatePorts>,
    hook: Arc<std::sync::Mutex<Option<ReleaseHook>>>,
    before_acquire: Arc<std::sync::Mutex<Option<ReleaseHook>>>,
}

impl wefton_state_ports::store::StorePort for ReleaseHookStore {
    fn get(
        &self,
        collection: &str,
        id: &str,
    ) -> Result<Option<wefton_state_ports::store::StoredRecord>, WeftonError> {
        self.inner.store().get(collection, id)
    }
    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
    ) -> Result<Vec<wefton_state_ports::store::StoredRecord>, WeftonError> {
        self.inner.store().list(collection, predicate)
    }
    fn insert(
        &self,
        collection: &str,
        record: &wefton_state_ports::store::InsertRecord,
    ) -> Result<
        wefton_state_ports::store::DurableCommit<wefton_state_ports::store::StoredRecord>,
        WeftonError,
    > {
        self.inner.store().insert(collection, record)
    }
    fn update(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
        mutator: &mut dyn FnMut(
            &mut wefton_state_ports::store::StoredRecord,
        ) -> Result<
            Option<wefton_state_ports::store::StoredRecord>,
            WeftonError,
        >,
    ) -> Result<
        wefton_state_ports::store::DurableCommit<wefton_state_ports::store::StoredRecord>,
        WeftonError,
    > {
        self.inner
            .store()
            .update(collection, id, expected_version, mutator)
    }
    fn update_many(
        &self,
        collection: &str,
        patches: &[wefton_state_ports::store::VersionedPatch],
    ) -> Result<
        wefton_state_ports::store::DurableCommit<Vec<wefton_state_ports::store::StoredRecord>>,
        WeftonError,
    > {
        self.inner.store().update_many(collection, patches)
    }
    fn delete(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
    ) -> Result<wefton_state_ports::store::DurableCommit<bool>, WeftonError> {
        self.inner.store().delete(collection, id, expected_version)
    }
    fn prune(
        &self,
        collection: &str,
        predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
        dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        self.inner.store().prune(collection, predicate, dry_run)
    }
    fn archive_and_prune(
        &self,
        collection: &str,
        archive_collection: &str,
        predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
        summarize: &mut dyn FnMut(
            &wefton_state_ports::store::StoredRecord,
        )
            -> Result<wefton_state_ports::store::InsertRecord, WeftonError>,
    ) -> Result<wefton_state_ports::store::DurableCommit<Vec<String>>, WeftonError> {
        self.inner
            .store()
            .archive_and_prune(collection, archive_collection, predicate, summarize)
    }
    fn commit_batch(
        &self,
        changes: &[wefton_state_ports::store::AuditedChange],
    ) -> Result<wefton_state_ports::store::DurableCommit<()>, WeftonError> {
        self.inner.store().commit_batch(changes)
    }
    fn commit_audited(
        &self,
        changes: &[wefton_state_ports::store::AuditedChange],
        obligations: &[wefton_state_ports::store::AuditObligation],
    ) -> Result<wefton_state_ports::store::DurableCommit<()>, WeftonError> {
        self.inner.store().commit_audited(changes, obligations)
    }
    fn commit_audited_at_head(
        &self,
        changes: &[wefton_state_ports::store::AuditedChange],
        obligations: &[wefton_state_ports::store::AuditObligation],
    ) -> Result<wefton_state_ports::store::DurableCommit<()>, WeftonError> {
        self.inner
            .store()
            .commit_audited_at_head(changes, obligations)
    }
    fn acquire_file_lock(
        &self,
        lock_file: &std::path::Path,
        options: &wefton_state_ports::store::LockOptions,
    ) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
        let wanted = wefton_maintenance::ops_maintenance::maintenance_lock_name();
        // One-shot hook fired before a maintenance-lock acquire: the hooked
        // caller runs a full pass here, so the acquiring caller (whose
        // pre-lock read already said due) crosses exactly the stale-read
        // window with no sleeps and no timing dependence.
        if lock_file.ends_with(&wanted)
            && let Some(before) = self.before_acquire.lock().unwrap().take()
        {
            before();
        }
        let lock = self.inner.store().acquire_file_lock(lock_file, options)?;
        if lock_file.ends_with(wanted) {
            Ok(Box::new(ReleaseHookLock {
                inner: lock,
                hook: self.hook.clone(),
            }))
        } else {
            Ok(lock)
        }
    }
    fn visit(
        &self,
        collection: &str,
        visitor: &mut dyn FnMut(
            &wefton_state_ports::store::StoredRecord,
        ) -> Result<(), WeftonError>,
    ) -> Result<(), WeftonError> {
        self.inner.store().visit(collection, visitor)
    }
}

/// State ports that behave exactly like the fixture's, except locks on the
/// maintenance lock file fire a one-shot hook on release.
pub struct ReleaseHookState {
    inner: Arc<dyn wefton_state_ports::store::StatePorts>,
    hooked: ReleaseHookStore,
}

impl ReleaseHookState {
    pub fn new(inner: Arc<dyn wefton_state_ports::store::StatePorts>, hook: ReleaseHook) -> Self {
        let slot = Arc::new(std::sync::Mutex::new(Some(hook)));
        Self {
            inner: inner.clone(),
            hooked: ReleaseHookStore {
                inner,
                hook: slot,
                before_acquire: Arc::new(std::sync::Mutex::new(None)),
            },
        }
    }
    /// Variant that fires `hook` before the next maintenance-lock acquire
    /// instead of after a release.
    pub fn with_acquire_hook(
        inner: Arc<dyn wefton_state_ports::store::StatePorts>,
        hook: ReleaseHook,
    ) -> Self {
        let slot = Arc::new(std::sync::Mutex::new(Some(hook)));
        Self {
            inner: inner.clone(),
            hooked: ReleaseHookStore {
                inner,
                hook: Arc::new(std::sync::Mutex::new(None)),
                before_acquire: slot,
            },
        }
    }
}

impl wefton_state_ports::store::StatePorts for ReleaseHookState {
    fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
        &self.hooked
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        self.inner.audit()
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        self.inner.filesystem()
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self.inner.credentials()
    }
    fn project_store(
        &self,
        project_id: &str,
    ) -> Result<&dyn wefton_state_ports::store::StorePort, WeftonError> {
        self.inner.project_store(project_id)
    }
}

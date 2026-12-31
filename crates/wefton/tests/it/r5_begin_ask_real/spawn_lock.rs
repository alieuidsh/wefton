//! Observe one worker's project lock. The independent holder uses the
//! unwrapped store, as do all project-scoped reads and writes.
use super::{Res, V};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::Sender,
    },
    thread::ThreadId,
    time::Duration,
};
use wefton_state_ports::store::*;

#[derive(Default)]
pub(crate) struct VirtualTimer(AtomicU64);

impl wefton_state_ports::store::reservation::Timer for VirtualTimer {
    fn elapsed(&self) -> Duration {
        Duration::from_nanos(self.0.load(Ordering::SeqCst))
    }

    fn sleep(&self, duration: Duration) {
        self.0
            .fetch_add(duration.as_nanos().try_into().unwrap(), Ordering::SeqCst);
    }
}

#[derive(Debug, PartialEq)]
pub(crate) enum Event {
    Attempt,
    Timeout,
    Acquired,
}

pub(crate) struct Observed {
    pub(crate) inner: Arc<dyn StatePorts>,
    pub(crate) worker: Arc<OnceLock<ThreadId>>,
    pub(crate) events: Sender<Event>,
    pub(crate) first: AtomicBool,
    pub(crate) path: PathBuf,
    pub(crate) timer: Option<Arc<VirtualTimer>>,
}

impl StatePorts for Observed {
    fn store(&self) -> &dyn StorePort {
        self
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
    fn project_store(&self, project: &str) -> Res<&dyn StorePort> {
        self.inner.project_store(project)
    }
}

impl StorePort for Observed {
    fn reservation_timer(&self) -> Option<Arc<dyn reservation::Timer>> {
        self.timer
            .as_ref()
            .map(|timer| timer.clone() as Arc<dyn reservation::Timer>)
    }

    fn acquire_file_lock(&self, path: &Path, options: &LockOptions) -> Res<Box<dyn AdvisoryLock>> {
        if self.worker.get() != Some(&std::thread::current().id()) || path != self.path {
            return self.inner.store().acquire_file_lock(path, options);
        }
        if let Some(timer) = &self.timer {
            assert_eq!(options.timeout, default_lock_options().timeout);
            let mut immediate = options.clone();
            immediate.timeout = Duration::ZERO;
            let result = self.inner.store().acquire_file_lock(path, &immediate);
            if result.as_ref().is_err_and(reservation::timed_out) {
                reservation::Timer::sleep(timer.as_ref(), options.timeout);
            }
            return result;
        }
        assert_eq!(options, &default_lock_options());
        let _ = self.events.send(Event::Attempt);
        // Keep the caller's production options checked above while making the
        // test adapter's real contention timeout short enough to retry promptly.
        let mut test_options = options.clone();
        if self.first.swap(false, Ordering::SeqCst) {
            test_options.timeout = std::time::Duration::from_millis(750);
        }
        let result = self.inner.store().acquire_file_lock(path, &test_options);
        match &result {
            Err(error)
                if matches!(error.details.get("reason"), Some(V::String(s)) if s == "lock_timeout")
                    && error.details.get("retryable") == Some(&V::Bool(true)) =>
            {
                let _ = self.events.send(Event::Timeout);
            }
            Ok(_) => {
                let _ = self.events.send(Event::Acquired);
            }
            _ => {}
        }
        result
    }

    fn get(&self, collection: &str, id: &str) -> Res<Option<StoredRecord>> {
        self.inner.store().get(collection, id)
    }
    fn snapshot_record(&self, collection: &str, id: &str) -> Res<Option<StoredRecord>> {
        self.inner.store().snapshot_record(collection, id)
    }
    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Res<Vec<StoredRecord>> {
        self.inner.store().list(collection, predicate)
    }
    fn list_bounded(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
        matches: usize,
        scanned: usize,
    ) -> Res<Bounded<Vec<StoredRecord>>> {
        self.inner
            .store()
            .list_bounded(collection, predicate, matches, scanned)
    }
    fn insert(&self, collection: &str, record: &InsertRecord) -> Res<DurableCommit<StoredRecord>> {
        self.inner.store().insert(collection, record)
    }
    fn update(
        &self,
        collection: &str,
        id: &str,
        version: Option<u64>,
        mutate: &mut dyn FnMut(&mut StoredRecord) -> Res<Option<StoredRecord>>,
    ) -> Res<DurableCommit<StoredRecord>> {
        self.inner.store().update(collection, id, version, mutate)
    }
    fn update_many(
        &self,
        collection: &str,
        patches: &[VersionedPatch],
    ) -> Res<DurableCommit<Vec<StoredRecord>>> {
        self.inner.store().update_many(collection, patches)
    }
    fn delete(&self, collection: &str, id: &str, version: Option<u64>) -> Res<DurableCommit<bool>> {
        self.inner.store().delete(collection, id, version)
    }
    fn prune(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
        dry: bool,
    ) -> Res<Vec<String>> {
        self.inner.store().prune(collection, predicate, dry)
    }
    fn archive_and_prune(
        &self,
        collection: &str,
        archive: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
        summarize: &mut dyn FnMut(&StoredRecord) -> Res<InsertRecord>,
    ) -> Res<DurableCommit<Vec<String>>> {
        self.inner
            .store()
            .archive_and_prune(collection, archive, predicate, summarize)
    }
    fn commit_batch(&self, changes: &[AuditedChange]) -> Res<DurableCommit<()>> {
        self.inner.store().commit_batch(changes)
    }
    fn commit_audited(
        &self,
        changes: &[AuditedChange],
        obligations: &[AuditObligation],
    ) -> Res<DurableCommit<()>> {
        self.inner.store().commit_audited(changes, obligations)
    }
    fn commit_audited_at_head(
        &self,
        changes: &[AuditedChange],
        obligations: &[AuditObligation],
    ) -> Res<DurableCommit<()>> {
        self.inner
            .store()
            .commit_audited_at_head(changes, obligations)
    }
    fn visit(
        &self,
        collection: &str,
        visitor: &mut dyn FnMut(&StoredRecord) -> Res<()>,
    ) -> Res<()> {
        self.inner.store().visit(collection, visitor)
    }
}

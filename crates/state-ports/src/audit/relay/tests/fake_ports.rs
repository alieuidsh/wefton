//! Fake store, audit and state ports recording relay calls.

use super::*;

pub(super) trait FixtureValue<T> {
    fn fixture(self) -> T;
}
impl<T, E> FixtureValue<T> for Result<T, E> {
    fn fixture(self) -> T {
        match self {
            Ok(value) => value,
            Err(_) => panic!("fixture operation failed"),
        }
    }
}
impl<T> FixtureValue<T> for Option<T> {
    fn fixture(self) -> T {
        self.ok_or(()).fixture()
    }
}
pub(super) type PublicRelayFn = fn(
    &dyn StatePorts,
    &Path,
    Option<&str>,
    &HeldValueRegistry,
    &mut AuditRelayBudget,
    &dyn Fn() -> Duration,
) -> Result<(), WeftonError>;
pub(super) type PublicValidateFn =
    fn(&[AuditedChange], &[AuditObligation]) -> Result<(), WeftonError>;
type Log = Arc<Mutex<Vec<String>>>;

pub(crate) fn io_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: "injected read failure".to_string(),
        details: BTreeMap::from([("fixture".into(), JsonValue::Bool(true))]),
    }
}

pub(crate) enum DeleteAction {
    Conflict,
    Absent,
    Changed(StoredRecord),
}

#[derive(Default)]
pub(super) struct RetryClock {
    micros: AtomicUsize,
    pub(super) first_lock_micros: AtomicUsize,
}

impl crate::store::reservation::Timer for RetryClock {
    fn elapsed(&self) -> Duration {
        Duration::from_micros(self.micros.load(Ordering::SeqCst) as u64)
    }
    fn sleep(&self, duration: Duration) {
        let prior = self
            .micros
            .fetch_add(duration.as_micros() as usize, Ordering::SeqCst);
        assert!(
            Duration::from_micros(prior as u64)
                < crate::store::DEFAULT_LOCK_TIMEOUT + Duration::from_millis(100),
            "unbounded relay retry"
        );
    }
}

fn busy(remaining: &AtomicUsize) -> Result<(), WeftonError> {
    if remaining
        .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
        .is_ok()
    {
        return Err(error(ErrorCode::IoError, "busy", Some("lock_timeout")));
    }
    Ok(())
}

pub(crate) struct FakeStore {
    pub(super) clock: Option<Arc<RetryClock>>,
    pub(super) busy_lists: AtomicUsize,
    pub(super) busy_final_lists: AtomicUsize,
    pub(super) busy_deletes: AtomicUsize,
    pub(super) busy_locks: AtomicUsize,
    label: String,
    log: Log,
    pub(crate) rows: Mutex<BTreeMap<String, StoredRecord>>,
    pub(crate) failure: Mutex<Option<(&'static str, WeftonError)>>,
    pub(super) final_scan_error: AtomicBool,
    lists: AtomicUsize,
    pub(super) restock: Mutex<Vec<StoredRecord>>,
    pub(crate) conflicts: AtomicBool,
    pub(crate) deletes: Mutex<VecDeque<DeleteAction>>,
    pub(crate) release_error: Arc<Mutex<Option<WeftonError>>>,
}

impl FakeStore {
    fn new(label: &str, rows: Vec<StoredRecord>, log: Log) -> Self {
        Self {
            clock: None,
            busy_lists: AtomicUsize::new(0),
            busy_final_lists: AtomicUsize::new(0),
            busy_deletes: AtomicUsize::new(0),
            busy_locks: AtomicUsize::new(0),
            label: label.into(),
            log,
            rows: Mutex::new(rows.into_iter().map(|row| (row.id.clone(), row)).collect()),
            failure: Mutex::new(None),
            conflicts: AtomicBool::new(false),
            final_scan_error: AtomicBool::new(false),
            lists: AtomicUsize::new(0),
            restock: Mutex::new(Vec::new()),
            deletes: Mutex::new(VecDeque::new()),
            release_error: Arc::new(Mutex::new(None)),
        }
    }

    fn record(&self, text: String) {
        self.log.lock().fixture().push(text);
    }

    fn fail(&self, operation: &str) -> Result<(), WeftonError> {
        match self.failure.lock().fixture().as_ref() {
            Some((name, error)) if *name == operation => Err(error.clone()),
            _ => Ok(()),
        }
    }
}

struct FakeLock {
    label: String,
    log: Log,
    error: Arc<Mutex<Option<WeftonError>>>,
}

impl AdvisoryLock for FakeLock {
    fn touch(&self) -> Result<(), WeftonError> {
        panic!("relay must not refresh locks")
    }
    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        self.log
            .lock()
            .fixture()
            .push(format!("{}.release", self.label));
        let error = self.error.lock().fixture().clone();
        match error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

impl StorePort for FakeStore {
    fn reservation_timer(&self) -> Option<Arc<dyn crate::store::reservation::Timer>> {
        self.clock
            .clone()
            .map(|clock| clock as Arc<dyn crate::store::reservation::Timer>)
    }

    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        self.record(format!("{}.get:{collection}:{id}", self.label));
        self.fail("get")?;
        assert_eq!(collection, COLLECTION);
        Ok(self.rows.lock().fixture().get(id).cloned())
    }
    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        self.record(format!("{}.list:{collection}", self.label));
        busy(&self.busy_lists)?;
        self.fail("list")?;
        let nth = self.lists.fetch_add(1, Ordering::SeqCst);
        if nth > 0 {
            busy(&self.busy_final_lists)?;
        }
        if nth > 0 && self.final_scan_error.load(Ordering::SeqCst) {
            return Err(io_error());
        }
        assert_eq!(collection, COLLECTION);
        if nth == 1 {
            let mut rows = self.rows.lock().fixture();
            for row in self.restock.lock().fixture().drain(..) {
                rows.insert(row.id.clone(), row);
            }
        }
        Ok(self
            .rows
            .lock()
            .fixture()
            .values()
            .filter(|row| predicate(row))
            .cloned()
            .collect())
    }
    fn delete(
        &self,
        collection: &str,
        id: &str,
        version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        self.record(format!(
            "{}.delete:{collection}:{id}:{version:?}",
            self.label
        ));
        busy(&self.busy_deletes)?;
        self.fail("delete")?;
        assert_eq!(collection, COLLECTION);
        let scripted = self.deletes.lock().fixture().pop_front();
        let conflict = scripted.is_some();
        match scripted {
            Some(DeleteAction::Absent) => {
                self.rows.lock().fixture().remove(id);
            }
            Some(DeleteAction::Changed(row)) => {
                self.rows.lock().fixture().insert(id.into(), row);
            }
            _ => {}
        }
        if conflict || self.conflicts.load(Ordering::SeqCst) {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "injected CAS conflict".into(),
                details: BTreeMap::new(),
            });
        }
        let mut rows = self.rows.lock().fixture();
        if rows.get(id).is_some_and(|row| version != Some(row.version)) {
            panic!("relay passed a different CAS version");
        }
        Ok(DurableCommit {
            value: rows.remove(id).is_some(),
        })
    }
    fn acquire_file_lock(
        &self,
        path: &Path,
        options: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        self.record(format!("{}.acquire:{}", self.label, path.display()));
        if let Some(clock) = &self.clock {
            let wait = clock.first_lock_micros.swap(0, Ordering::SeqCst);
            if wait != 0 {
                assert_eq!(options.timeout, crate::store::DEFAULT_LOCK_TIMEOUT);
            }
            clock.micros.fetch_add(wait, Ordering::SeqCst);
        }
        busy(&self.busy_locks)?;
        self.fail("acquire")?;
        Ok(Box::new(FakeLock {
            label: self.label.clone(),
            log: self.log.clone(),
            error: self.release_error.clone(),
        }))
    }
    fn insert(
        &self,
        _: &str,
        _: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        panic!("relay must not insert domain state")
    }
    fn update(
        &self,
        _: &str,
        _: &str,
        _: Option<u64>,
        _: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        panic!("relay must not update domain state")
    }
    fn update_many(
        &self,
        _: &str,
        _: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        panic!("no domain updates")
    }
    fn prune(
        &self,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
        _: bool,
    ) -> Result<Vec<String>, WeftonError> {
        panic!("no retention mutation")
    }
    fn archive_and_prune(
        &self,
        _: &str,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
        _: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        panic!("no retention mutation")
    }
    fn commit_audited(
        &self,
        _: &[AuditedChange],
        _: &[AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        panic!("relay must not recommit state")
    }
}

pub(crate) struct FakeAudit {
    pub(super) busy_reads: AtomicUsize,
    log: Log,
    pub(crate) history: Mutex<Vec<AuditRecord>>,
    pub(crate) new_lines: AtomicUsize,
    pub(crate) failure: Mutex<Option<(&'static str, WeftonError)>>,
    pub(crate) returned: Mutex<Option<AuditRecord>>,
    pub(crate) after_write_error: Mutex<Option<WeftonError>>,
    pub(super) observation_before_full_read: AtomicBool,
    pub(super) observation_before_append: AtomicBool,
}

impl FakeAudit {
    fn new(log: Log) -> Self {
        Self {
            log,
            busy_reads: AtomicUsize::new(0),
            history: Mutex::new(Vec::new()),
            new_lines: AtomicUsize::new(0),
            failure: Mutex::new(None),
            returned: Mutex::new(None),
            after_write_error: Mutex::new(None),
            observation_before_full_read: AtomicBool::new(false),
            observation_before_append: AtomicBool::new(false),
        }
    }

    fn fail(&self, operation: &str) -> Result<(), WeftonError> {
        match self.failure.lock().fixture().as_ref() {
            Some((name, error)) if *name == operation => Err(error.clone()),
            _ => Ok(()),
        }
    }

    fn observe(&self, history: &mut Vec<AuditRecord>) {
        let seq = history.last().map_or(1, |record| record.seq + 1);
        let mut observation = audit_record(&event("observation"), seq);
        observation.data = JsonValue::Object(BTreeMap::new());
        history.push(observation);
        self.new_lines.fetch_add(1, Ordering::SeqCst);
        self.log
            .lock()
            .fixture()
            .push(format!("audit.observation:{seq}"));
    }
}

impl AuditPort for FakeAudit {
    fn read_since(
        &self,
        cursor: u64,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        self.log
            .lock()
            .fixture()
            .push(format!("audit.read:{cursor}"));
        busy(&self.busy_reads)?;
        self.fail("read")?;
        let mut history = self.history.lock().fixture();
        if cursor == 0
            && self
                .observation_before_full_read
                .swap(false, Ordering::SeqCst)
        {
            self.observe(&mut history);
        }
        Ok(history.iter().filter(|r| r.seq > cursor).cloned().collect())
    }
    fn append(
        &self,
        event: &SanitizedAuditEvent,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditRecord, WeftonError> {
        let candidate = audit_record(event, 1);
        let key = record_key(&candidate).fixture();
        self.log
            .lock()
            .fixture()
            .push(format!("audit.append:{key}"));
        self.fail("append")?;
        if let Some(record) = self.returned.lock().fixture().clone() {
            return Ok(record);
        }
        let mut history = self.history.lock().fixture();
        if self.observation_before_append.swap(false, Ordering::SeqCst) {
            self.observe(&mut history);
        }
        if let Some(existing) = history.iter().find(|r| record_key(r) == Some(key)) {
            assert!(
                event_matches(existing, event),
                "relay tried confirming different content"
            );
            return Ok(existing.clone());
        }
        let seq = history.last().map_or(1, |r| r.seq + 1);
        let record = audit_record(event, seq);
        history.push(record.clone());
        self.new_lines.fetch_add(1, Ordering::SeqCst);
        if let Some(error) = self.after_write_error.lock().fixture().take() {
            return Err(error);
        }
        Ok(record)
    }
    fn read_tail(&self, _: usize, _: &mut dyn FnMut(u64)) -> Result<Vec<AuditRecord>, WeftonError> {
        panic!("unexpected read_tail")
    }
    fn verify(
        &self,
        _: &AuditVerifyOptions,
        _: &mut dyn FnMut(u64),
    ) -> Result<AuditVerification, WeftonError> {
        panic!("unexpected verify")
    }
    fn archive(
        &self,
        _: &AuditArchiveRequest,
        _: &mut dyn FnMut(u64),
    ) -> Result<AuditArchiveResult, WeftonError> {
        panic!("unexpected archive")
    }
}

pub(crate) struct FakeState {
    pub(crate) global: FakeStore,
    pub(crate) projects: BTreeMap<String, FakeStore>,
    pub(crate) audit: FakeAudit,
    log: Log,
    accesses: AtomicUsize,
}

impl FakeState {
    pub(crate) fn new(rows: Vec<StoredRecord>) -> Self {
        let log = Arc::new(Mutex::new(Vec::new()));
        Self {
            global: FakeStore::new("global", rows, log.clone()),
            projects: BTreeMap::new(),
            audit: FakeAudit::new(log.clone()),
            log,
            accesses: AtomicUsize::new(0),
        }
    }

    pub(crate) fn project(&mut self, id: &str, rows: Vec<StoredRecord>) {
        self.projects
            .insert(id.into(), FakeStore::new(id, rows, self.log.clone()));
    }

    pub(crate) fn calls(&self) -> Vec<String> {
        self.log.lock().fixture().clone()
    }

    pub(super) fn no_access(&self) {
        assert!(self.calls().is_empty());
        assert_eq!(self.accesses.load(Ordering::SeqCst), 0);
    }
}

impl StatePorts for FakeState {
    fn store(&self) -> &dyn StorePort {
        self.accesses.fetch_add(1, Ordering::SeqCst);
        &self.global
    }
    fn audit(&self) -> &dyn AuditPort {
        self.accesses.fetch_add(1, Ordering::SeqCst);
        &self.audit
    }
    fn project_store(&self, id: &str) -> Result<&dyn StorePort, WeftonError> {
        self.accesses.fetch_add(1, Ordering::SeqCst);
        self.log
            .lock()
            .fixture()
            .push(format!("state.project:{id}"));
        self.projects
            .get(id)
            .map(|store| store as &dyn StorePort)
            .ok_or_else(io_error)
    }
    fn filesystem(&self) -> &dyn crate::filesystem::FilesystemPort {
        panic!("no filesystem use")
    }
    fn credentials(&self) -> &dyn crate::credentials::CredentialPort {
        panic!("no credential use")
    }
}

impl FakeState {
    pub(super) fn conflict_mode(&self) {
        self.global.conflicts.store(true, Ordering::SeqCst);
    }
}

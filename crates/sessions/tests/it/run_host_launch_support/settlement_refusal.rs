use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::{
    AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, InsertRecord, LockOptions,
    StatePorts, StorePort, StoredRecord, VersionedPatch,
};

fn settlement_write_refused() -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: "fixture: settlement_write_refused".into(),
        details: [(
            "reason".into(),
            JsonValue::String("settlement_write_refused".into()),
        )]
        .into(),
    }
}

struct SettlementRefusingStore {
    inner: Arc<dyn StatePorts>,
    project: String,
    gate: Arc<AtomicBool>,
}
impl SettlementRefusingStore {
    fn armed(&self) -> bool {
        self.gate.load(Ordering::SeqCst)
    }
    fn refuse(&self, collection: &str) -> bool {
        self.armed() && Self::refused_collection(collection)
    }
    fn refused_collection(collection: &str) -> bool {
        matches!(collection, "reply-settlements" | "settled-replies")
    }
    fn refused_obligation(key: &str) -> bool {
        let Some(hex) = key.strip_prefix("audit.obligation/") else {
            return false;
        };
        if hex.len() % 2 != 0 {
            return false;
        }
        let bytes: Option<Vec<u8>> = hex
            .as_bytes()
            .chunks(2)
            .map(|pair| {
                let digits = std::str::from_utf8(pair).ok()?;
                u8::from_str_radix(digits, 16).ok()
            })
            .collect();
        bytes.is_some_and(|bytes| {
            std::str::from_utf8(&bytes).is_ok_and(|identity| identity.starts_with("reply.settle/"))
        })
    }
    fn store(&self) -> Result<&dyn StorePort, WeftonError> {
        self.inner.project_store(&self.project)
    }
    fn check_changes(&self, changes: &[AuditedChange]) -> Result<(), WeftonError> {
        let refused = self.armed()
            && changes.iter().any(|change| match change {
                AuditedChange::Insert { collection, .. } => Self::refused_collection(collection),
                AuditedChange::Replace { collection, .. } => Self::refused_collection(collection),
                AuditedChange::Delete { collection, .. } => Self::refused_collection(collection),
                AuditedChange::Fence { .. } => false,
            });
        if refused {
            Err(settlement_write_refused())
        } else {
            Ok(())
        }
    }
    fn check_obligations(&self, obligations: &[AuditObligation]) -> Result<(), WeftonError> {
        if self.armed()
            && obligations
                .iter()
                .any(|obligation| Self::refused_obligation(&obligation.key))
        {
            return Err(settlement_write_refused());
        }
        Ok(())
    }
}
#[rustfmt::skip]
impl StorePort for SettlementRefusingStore {
    fn get(&self, c: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> { self.store()?.get(c, id) }
    fn list(&self, c: &str, p: &dyn Fn(&StoredRecord) -> bool) -> Result<Vec<StoredRecord>, WeftonError> { self.store()?.list(c, p) }
    fn insert(&self, c: &str, r: &InsertRecord) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        if self.refuse(c) { return Err(settlement_write_refused()); }
        self.store()?.insert(c, r)
    }
    fn update(&self, c: &str, id: &str, v: Option<u64>, f: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        if self.refuse(c) { return Err(settlement_write_refused()); }
        self.store()?.update(c, id, v, f)
    }
    fn update_many(&self, c: &str, p: &[VersionedPatch]) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        if self.refuse(c) { return Err(settlement_write_refused()); }
        self.store()?.update_many(c, p)
    }
    fn delete(&self, c: &str, id: &str, v: Option<u64>) -> Result<DurableCommit<bool>, WeftonError> {
        if self.refuse(c) { return Err(settlement_write_refused()); }
        self.store()?.delete(c, id, v)
    }
    fn prune(&self, c: &str, p: &dyn Fn(&StoredRecord) -> bool, l: bool) -> Result<Vec<String>, WeftonError> {
        if self.refuse(c) { return Err(settlement_write_refused()); }
        self.store()?.prune(c, p, l)
    }
    fn archive_and_prune(&self, c: &str, a: &str, p: &dyn Fn(&StoredRecord) -> bool, f: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        if self.refuse(c) || self.refuse(a) { return Err(settlement_write_refused()); }
        self.store()?.archive_and_prune(c, a, p, f)
    }
    fn commit_batch(&self, changes: &[AuditedChange]) -> Result<DurableCommit<()>, WeftonError> { self.check_changes(changes)?; self.store()?.commit_batch(changes) }
    fn commit_audited(&self, changes: &[AuditedChange], o: &[AuditObligation]) -> Result<DurableCommit<()>, WeftonError> { self.check_changes(changes)?; self.check_obligations(o)?; self.store()?.commit_audited(changes, o) }
    fn commit_audited_at_head(&self, changes: &[AuditedChange], o: &[AuditObligation]) -> Result<DurableCommit<()>, WeftonError> { self.check_changes(changes)?; self.check_obligations(o)?; self.store()?.commit_audited_at_head(changes, o) }
    fn acquire_file_lock(&self, p: &std::path::Path, o: &LockOptions) -> Result<Box<dyn AdvisoryLock>, WeftonError> { self.store()?.acquire_file_lock(p, o) }
}
pub struct SettlementRefusingState {
    inner: Arc<dyn StatePorts>,
    project: String,
    refusing: SettlementRefusingStore,
}
impl SettlementRefusingState {
    pub fn for_project(inner: Arc<dyn StatePorts>, project: String) -> Self {
        Self::for_project_gated(inner, project, Arc::new(AtomicBool::new(true)))
    }
    pub fn for_project_gated(
        inner: Arc<dyn StatePorts>,
        project: String,
        gate: Arc<AtomicBool>,
    ) -> Self {
        let refusing = SettlementRefusingStore {
            inner: inner.clone(),
            project: project.clone(),
            gate,
        };
        Self {
            inner,
            project,
            refusing,
        }
    }
}
impl StatePorts for SettlementRefusingState {
    fn store(&self) -> &dyn StorePort {
        self.inner.store()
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
    fn project_store(&self, project: &str) -> Result<&dyn StorePort, WeftonError> {
        self.inner.project_store(project)?;
        if project == self.project {
            Ok(&self.refusing)
        } else {
            self.inner.project_store(project)
        }
    }
}

use super::*;
use wefton_state_ports::store::{
    AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, InsertRecord, LockOptions,
    VersionedPatch,
};
struct ConflictStore<'a> {
    inner: &'a dyn StorePort,
}
impl StorePort for ConflictStore<'_> {
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        self.inner.get(collection, id)
    }
    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        self.inner.list(collection, predicate)
    }
    fn insert(
        &self,
        collection: &str,
        record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.inner.insert(collection, record)
    }
    fn update(
        &self,
        collection: &str,
        id: &str,
        version: Option<u64>,
        mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.inner.update(collection, id, version, mutator)
    }
    fn update_many(
        &self,
        collection: &str,
        patches: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        self.inner.update_many(collection, patches)
    }
    fn delete(
        &self,
        collection: &str,
        id: &str,
        version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        self.inner.delete(collection, id, version)
    }
    fn prune(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
        dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        self.inner.prune(collection, predicate, dry_run)
    }
    fn archive_and_prune(
        &self,
        collection: &str,
        archive: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
        summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        self.inner
            .archive_and_prune(collection, archive, predicate, summarize)
    }
    fn commit_audited(
        &self,
        _: &[AuditedChange],
        _: &[AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Conflict,
            message: "conflict".into(),
            details: Default::default(),
        })
    }
    fn commit_batch(&self, changes: &[AuditedChange]) -> Result<DurableCommit<()>, WeftonError> {
        self.inner.commit_batch(changes)
    }
    fn commit_audited_at_head(
        &self,
        changes: &[AuditedChange],
        obligations: &[AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        self.inner.commit_audited_at_head(changes, obligations)
    }
    fn acquire_file_lock(
        &self,
        path: &std::path::Path,
        options: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        self.inner.acquire_file_lock(path, options)
    }
}
/// Scratch dir that is removed even when an assertion panics.
/// Declared before the store so the store drops first.
struct ScratchDir(std::path::PathBuf);

impl ScratchDir {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "wefton-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(root.join("projects").join("project")).unwrap();
        Self(root)
    }

    fn project_dir(&self) -> std::path::PathBuf {
        self.0.join("projects").join("project")
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn conflict_reread_refuses_other_project_task() {
    let task = StoredRecord {
        id: "task".into(),
        version: 1,
        fields: [
            ("projectId".into(), text_value("other")),
            ("assignee".into(), text_value("owner")),
            (
                "ownerEpoch".into(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1)),
            ),
        ]
        .into(),
    };
    let run = StoredRecord {
        id: "run".into(),
        version: 1,
        fields: [
            ("taskId".into(), text_value("task")),
            ("expectedOwner".into(), text_value("owner")),
            (
                "expectedEpoch".into(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1)),
            ),
        ]
        .into(),
    };
    let plan = Plan {
        project: "project".into(),
        changes: vec![],
        audits: vec![],
        epoch: JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(2)),
    };
    let scratch = ScratchDir::new("transfer-conflict");
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: scratch.project_dir(),
            lock_timeout: std::time::Duration::from_secs(5),
            max_cache_bytes: 1024 * 1024,
        });
    store
        .insert(
            "tasks",
            &InsertRecord {
                id: task.id.clone(),
                fields: task.fields.clone(),
            },
        )
        .unwrap();
    let error = plan
        .commit(&ConflictStore { inner: &store }, run)
        .unwrap_err();
    drop(store);
    assert_eq!(
        error.details.get("reason"),
        Some(&text_value("transfer_data_invalid"))
    );
}

#[test]
fn conflict_reread_same_project_task_reports_retryable_conflict() {
    let task = StoredRecord {
        id: "task".into(),
        version: 1,
        fields: [
            ("projectId".into(), text_value("project")),
            ("assignee".into(), text_value("owner")),
            (
                "ownerEpoch".into(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1)),
            ),
        ]
        .into(),
    };
    let run = StoredRecord {
        id: "run".into(),
        version: 1,
        fields: [
            ("taskId".into(), text_value("task")),
            ("expectedOwner".into(), text_value("owner")),
            (
                "expectedVersion".into(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1)),
            ),
            (
                "expectedEpoch".into(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1)),
            ),
        ]
        .into(),
    };
    let plan = Plan {
        project: "project".into(),
        changes: vec![],
        audits: vec![],
        epoch: JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(2)),
    };
    let scratch = ScratchDir::new("transfer-control");
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: scratch.project_dir(),
            lock_timeout: std::time::Duration::from_secs(5),
            max_cache_bytes: 1024 * 1024,
        });
    store
        .insert(
            "tasks",
            &InsertRecord {
                id: task.id.clone(),
                fields: task.fields.clone(),
            },
        )
        .unwrap();
    let error = plan
        .commit(&ConflictStore { inner: &store }, run)
        .unwrap_err();
    drop(store);
    assert_eq!(
        error.details.get("reason"),
        Some(&text_value("transfer_conflict"))
    );
}

#[test]
fn verify_owner_compares_record_versions() {
    // The under-lock compare is on the record version: a task with the same
    // owner and epoch but a new version refuses the late ask and names the
    // holder. The same version passes.
    let task = StoredRecord {
        id: "task".into(),
        version: 2,
        fields: [
            ("projectId".into(), text_value("project")),
            ("assignee".into(), text_value("owner")),
            (
                "ownerEpoch".into(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1)),
            ),
        ]
        .into(),
    };
    let run_at = |version: Option<u64>| StoredRecord {
        id: "run".into(),
        version: 1,
        fields: [
            ("taskId".into(), text_value("task")),
            ("expectedOwner".into(), text_value("owner")),
            (
                "expectedEpoch".into(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1)),
            ),
        ]
        .into_iter()
        .chain(version.map(|stamped| {
            (
                "expectedVersion".into(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(stamped)),
            )
        }))
        .collect(),
    };
    let error = super::verify_owner(&task, &run_at(Some(1))).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&text_value("task_owner_changed"))
    );
    assert_eq!(
        error.details.get("holder"),
        Some(&text_value("owner")),
        "the loser is told who holds it"
    );
    assert!(error.message.contains("owner"), "{}", error.message);
    super::verify_owner(&task, &run_at(Some(2))).expect("the same version passes");
    // An unstamped run must not bypass the version fence.
    assert!(super::verify_owner(&task, &run_at(None)).is_err());
    let moved = StoredRecord {
        version: 2,
        fields: [
            ("taskId".into(), text_value("task")),
            ("expectedOwner".into(), text_value("someone-else")),
            (
                "expectedEpoch".into(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1)),
            ),
        ]
        .into(),
        ..task.clone()
    };
    let error = super::verify_owner(&task, &moved).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&text_value("task_owner_changed"))
    );
}

#[test]
fn transfer_refusal_names_the_leader_and_how_to_ask() {
    let error = super::transfer_refused("p1", Some("lead-1".to_string()));
    assert!(
        error.message.contains("agent:lead-1"),
        "the holder is named: {error:?}"
    );
    assert!(
        error.message.contains("wefton message send lead-1"),
        "the ask path is named: {error:?}"
    );
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("leader_required".into()))
    );
    assert_eq!(
        error.details.get("leaderId"),
        Some(&JsonValue::String("lead-1".into()))
    );
    assert_eq!(
        error.details.get("projectId"),
        Some(&JsonValue::String("p1".into()))
    );
    let lonely = super::transfer_refused("p1", None);
    assert!(
        lonely.message.contains("leader acquire"),
        "without a holder the person path is named: {lonely:?}"
    );
}

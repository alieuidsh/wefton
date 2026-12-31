use super::cleanup_rig::{
    agent, assert_state_removal, fixture_error, id, identity, item_events, state_item, string, tree,
};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};
use wefton_contracts::platform_records::PlatformDeadline;
use wefton_contracts::platform_tree_records::*;
use wefton_execution_ports::process::*;
use wefton_feature_ports::agents::*;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_maintenance::ops_cleanup::*;
use wefton_state_ports::audit::*;
use wefton_state_ports::filesystem::*;
use wefton_state_ports::store::*;

#[derive(Default)]
struct Memory {
    records: BTreeMap<String, Vec<StoredRecord>>,
    directories: BTreeSet<PathBuf>,
    files: BTreeMap<PathBuf, Vec<u8>>,
    links: BTreeMap<PathBuf, PathBuf>,
    dirty: BTreeSet<PathBuf>,
    branches: BTreeMap<PathBuf, String>,
    calls: Vec<(String, Vec<String>)>,
    events: Vec<JsonValue>,
    log: Vec<String>,
    reads: usize,
    unbounded_reads: usize,
    fresh_report: bool,
    sidecar_budget: usize,
    listings: usize,
    lose_on_intent: bool,
    lose_on_branch: bool,
    lost: bool,
    writes: usize,
    reactivate: bool,
    deny_lock: bool,
    process_failure: bool,
    retention_owned: bool,
    retention_crash: bool,
    retention_changed: bool,
    retention_pending: bool,
    audit_failure: bool,
    fail_outcome: bool,
    changed_on_intent: bool,
    identity_changed: bool,
    maintenance_locked: bool,
    maintenance_held: bool,
    faults: r15::Faults,
    after_barrier: Option<fn(&mut Memory)>,
    on_lock: Option<fn(&mut Memory)>,
    metadata_error: bool,
}

#[derive(Clone, Default)]
struct Rig(Arc<Mutex<Memory>>);

struct Boundary {
    rig: Rig,
    root: PathBuf,
}

struct Pin(EntryIdentity, Rig);

struct Lock {
    rig: Rig,
    id: String,
}

impl Rig {
    fn fixture() -> Self {
        let rig = Self::default();
        {
            let mut m = rig.0.lock().unwrap();
            m.records.insert(
                "projects".into(),
                vec![StoredRecord {
                    id: "p".into(),
                    version: 1,
                    fields: BTreeMap::from([
                        ("name".into(), string("project")),
                        ("repo".into(), string("repo")),
                        ("policy".into(), JsonValue::Object(BTreeMap::new())),
                    ]),
                }],
            );
            m.records.insert(
                "agents".into(),
                vec![agent('a', "RETIRED", None), agent('d', "IDLE", None)],
            );
            m.directories.insert(PathBuf::from("data"));
        }
        rig.state_folder('a', "runtime", 33);
        rig.state_folder('d', "runtime", 7);
        rig
    }
    fn state_path(letter: char, runtime: &str) -> PathBuf {
        Path::new("data")
            .join("plugin-state")
            .join(runtime)
            .join(id(letter))
    }
    fn state_folder(&self, letter: char, runtime: &str, bytes: usize) -> PathBuf {
        let path = Self::state_path(letter, runtime);
        let mut m = self.0.lock().unwrap();
        for parent in path.ancestors() {
            m.directories.insert(parent.to_path_buf());
        }
        m.files.insert(path.join("state.bin"), vec![b'x'; bytes]);
        path
    }
    fn worktrees(&self) {
        let a = PathBuf::from("data").join("worktrees").join("a");
        let b = PathBuf::from("data").join("worktrees").join("b");
        let mut m = self.0.lock().unwrap();
        m.records.insert(
            "agents".into(),
            vec![
                agent('a', "RETIRED", Some(&a)),
                agent('b', "RETIRED", Some(&b)),
                agent('c', "RETIRED", Some(&b)),
                agent('d', "IDLE", None),
            ],
        );
        for path in [&a, &b] {
            for parent in path.ancestors() {
                m.directories.insert(parent.to_path_buf());
            }
        }
        m.branches.insert(a, "clean".into());
        m.branches.insert(b.clone(), "dirty".into());
        m.dirty.insert(b.clone());
        m.files.insert(
            b.join("uncommitted.txt"),
            b"UNCOMMITTED PRIVATE CONTENT".to_vec(),
        );
    }
    fn query(&self, kinds: Vec<LeftoverKind>) -> LeftoverQuery {
        LeftoverQuery {
            data_dir: "data".into(),
            project_id: None,
            agent_ids: None,
            kinds,
        }
    }
    fn list(&self, kinds: Vec<LeftoverKind>) -> LeftoverListing {
        list_retired_leftovers(self, self, None, &self.query(kinds)).unwrap()
    }
    fn request(&self, kinds: Vec<LeftoverKind>, force: bool) -> RemovalRequest {
        RemovalRequest {
            data_dir: "data".into(),
            project_id: None,
            actor: "human:owner".into(),
            force,
            agent_ids: None,
            kinds,
            now: std::time::SystemTime::now(),
        }
    }
    fn remove(&self, kinds: Vec<LeftoverKind>, force: bool) -> CleanupResult {
        remove_retired_leftovers(self, self, None, self, &self.request(kinds, force)).unwrap()
    }
    fn erase(m: &mut Memory, path: &Path) {
        m.directories.retain(|p| !p.starts_with(path));
        m.files.retain(|p, _| !p.starts_with(path));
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
    fn commit_audited(
        &self,
        _changes: &[wefton_state_ports::store::AuditedChange],
        _obligations: &[wefton_state_ports::store::AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        unreachable!("commit_audited: not used by this unit")
    }
    fn commit_audited_at_head(
        &self,
        changes: &[AuditedChange],
        obligations: &[AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        let [AuditedChange::Insert { collection, record }, rest @ ..] = changes else {
            panic!("insert required")
        };
        let [obligation] = obligations else {
            panic!("one obligation required")
        };
        let mut memory = self.0.lock().unwrap();
        memory.writes += 1;
        memory
            .records
            .entry(collection.clone())
            .or_default()
            .push(StoredRecord {
                id: record.id.clone(),
                version: 1,
                fields: record.fields.clone(),
            });
        for change in rest {
            let pending = memory
                .records
                .entry("retention-pending".into())
                .or_default();
            match change {
                AuditedChange::Insert { collection, record }
                    if collection == "retention-pending" =>
                {
                    assert!(!pending.iter().any(|row| row.id == record.id));
                    pending.push(StoredRecord {
                        id: record.id.clone(),
                        version: 1,
                        fields: record.fields.clone(),
                    });
                }
                AuditedChange::Delete {
                    collection,
                    id,
                    version,
                } if collection == "retention-pending" => {
                    let pos = pending
                        .iter()
                        .position(|row| row.id == *id && row.version == *version)
                        .unwrap();
                    pending.remove(pos);
                }
                _ => panic!("unexpected change"),
            }
        }
        if memory.retention_pending {
            memory
                .records
                .entry("audit-obligations".into())
                .or_default()
                .push(StoredRecord {
                    id: obligation.key.clone(),
                    version: 1,
                    fields: BTreeMap::new(),
                });
        }
        memory.log.push(collection.clone());
        memory
            .events
            .push(sanitized_audit_event_value(&obligation.event).clone());
        memory.log.push("audit".into());
        Ok(DurableCommit { value: () })
    }
    fn get(&self, _collection: &str, _id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        let mut m = self.0.lock().unwrap();
        m.reads += 1;
        m.log.push(format!("read:{_id}"));
        if m.reactivate
            && _collection == "agents"
            && m.records
                .get("agents")
                .is_some_and(|rows| rows.iter().any(|row| row.id == _id))
        {
            m.records.insert("runs".into(), vec![r19::running_run(_id)]);
        }
        Ok(m.records
            .get(_collection)
            .and_then(|rows| rows.iter().find(|r| r.id == _id))
            .cloned())
    }
    fn list(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        let mut m = self.0.lock().unwrap();
        m.reads += 1;
        Ok(m.records
            .get(_collection)
            .into_iter()
            .flatten()
            .filter(|r| _predicate(r))
            .cloned()
            .collect())
    }
    fn insert(
        &self,
        collection: &str,
        record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.0.lock().unwrap().writes += 1;
        if !matches!(
            collection,
            "maintenance-last-pass"
                | "retention-pending"
                | "retention-removal"
                | "retention-cursors"
        ) {
            return Err(fixture_error());
        }
        let mut m = self.0.lock().unwrap();
        let rows = m.records.entry(collection.to_string()).or_default();
        if rows.iter().any(|row| row.id == record.id) {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "record already exists".into(),
                details: BTreeMap::new(),
            });
        }
        let stored = StoredRecord {
            id: record.id.clone(),
            version: 1,
            fields: record.fields.clone(),
        };
        rows.push(stored.clone());
        Ok(DurableCommit { value: stored })
    }
    fn update(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
        mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.0.lock().unwrap().writes += 1;
        if !matches!(collection, "maintenance-last-pass" | "retention-cursors") {
            return Err(fixture_error());
        }
        let mut m = self.0.lock().unwrap();
        let Some(current) = m
            .records
            .entry(collection.to_string())
            .or_default()
            .iter_mut()
            .find(|row| row.id == id)
        else {
            return Err(WeftonError {
                code: ErrorCode::NotFound,
                message: "record not found".into(),
                details: BTreeMap::new(),
            });
        };
        if let Some(expected) = expected_version
            && current.version != expected
        {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "version mismatch".into(),
                details: BTreeMap::new(),
            });
        }
        let mut draft = current.clone();
        let next = mutator(&mut draft)?.unwrap_or(draft);
        let committed = StoredRecord {
            id: id.to_string(),
            version: current.version + 1,
            fields: next.fields,
        };
        *current = committed.clone();
        Ok(DurableCommit { value: committed })
    }
    fn update_many(
        &self,
        _collection: &str,
        _patches: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        self.0.lock().unwrap().writes += 1;
        Err(fixture_error())
    }
    fn delete(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        if _collection == "retention-removal" {
            let mut m = self.0.lock().unwrap();
            let rows = m.records.get_mut(_collection).expect("retirement exists");
            rows.retain(|row| row.id != _id);
            return Ok(DurableCommit { value: true });
        }
        self.0.lock().unwrap().writes += 1;
        Err(fixture_error())
    }
    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        self.0.lock().unwrap().writes += 1;
        Err(fixture_error())
    }
    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        self.0.lock().unwrap().writes += 1;
        Err(fixture_error())
    }
    fn acquire_file_lock(
        &self,
        lock_file: &std::path::Path,
        _options: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        if lock_file.ends_with("maintenance.lock") {
            let mut memory = self.0.lock().unwrap();
            if memory.maintenance_held {
                return Err(WeftonError {
                    code: ErrorCode::Conflict,
                    message: "held".into(),
                    details: BTreeMap::from([("reason".into(), string("lock_timeout"))]),
                });
            }
            if memory.faults.acquire {
                return Err(fixture_error());
            }
            assert!(
                !memory.maintenance_locked,
                "maintenance lock acquired twice"
            );
            memory.maintenance_locked = true;
            return Ok(Box::new(r15::MaintenanceLock(self.clone())));
        }
        if lock_file.ends_with("locks/audit-obligations.lock") {
            return Ok(Box::new(agent_ports::RetentionBarrier(self.clone())));
        }
        self.0.lock().unwrap().writes += 1;
        Err(fixture_error())
    }
}

#[path = "retention_batch/agent.rs"]
mod agent_ports;
#[path = "retention_batch/boundary.rs"]
mod boundary;
#[test]
fn edge_size_text_huge() {
    for (bytes, expected) in [
        (1023, "1023 B"),
        (1048575, "1024.0 KB"),
        (1073741823, "1024.0 MB"),
        (1099511627775, "1024.0 GB"),
        (u64::MAX, "16777216.0 TB"),
    ] {
        assert_eq!(size_text(Some(bytes)), expected);
    }
}

#[test]
fn edge_size_boundaries() {
    for (bytes, expected) in [
        (0, "0 B"),
        (1, "1 B"),
        (1023, "1023 B"),
        (1024, "1.0 KB"),
        (1025, "1.0 KB"),
        (1280, "1.3 KB"),
        (2304, "2.3 KB"),
        (1048575, "1024.0 KB"),
        (1048576, "1.0 MB"),
        (1048577, "1.0 MB"),
        (1073741823, "1024.0 MB"),
        (1073741824, "1.0 GB"),
        (1073741825, "1.0 GB"),
        (1099511627775, "1024.0 GB"),
        (1099511627776, "1.0 TB"),
        (1099511627777, "1.0 TB"),
        (u64::MAX - 1, "16777216.0 TB"),
        (u64::MAX, "16777216.0 TB"),
    ] {
        assert!(
            size_text(Some(bytes)) == expected,
            "exact size at byte boundary"
        );
    }
}

#[test]
fn edge_list_known_project() {
    let rig = Rig::fixture();
    let mut query = rig.query(vec![LeftoverKind::State]);
    query.project_id = Some("p".into());
    let listing = list_retired_leftovers(&rig, &rig, None, &query).unwrap();
    assert_eq!(listing.leftovers, vec![state_item('a', "runtime", 33)]);
    assert_eq!(listing.project_id, Some("p".into()));
}

#[test]
fn edge_list_engine_absent() {
    let rig = Rig::fixture();
    rig.worktrees();
    let listing = rig.list(vec![LeftoverKind::State, LeftoverKind::Worktree]);
    assert_eq!(
        listing
            .leftovers
            .iter()
            .map(|i| (i.kind.clone(), i.agent_id.clone()))
            .collect::<Vec<_>>(),
        vec![
            (LeftoverKind::State, Some(id('a'))),
            (LeftoverKind::Worktree, Some(id('a'))),
            (LeftoverKind::Worktree, Some(id('b')))
        ]
    );
    assert_eq!(listing.skipped, vec![]);
}

#[test]
fn edge_list_filters() {
    let rig = Rig::fixture();
    for kinds in [vec![], vec![LeftoverKind::State, LeftoverKind::State]] {
        let query = rig.query(kinds.clone());
        let listing = list_retired_leftovers(&rig, &rig, None, &query).unwrap();
        assert_eq!(
            listing.leftovers,
            if kinds.is_empty() {
                vec![]
            } else {
                vec![state_item('a', "runtime", 33)]
            }
        );
    }
    for ids in [
        vec![],
        vec![String::new()],
        vec!["   ".into()],
        vec!["未知".into()],
        vec![id('a'), id('a')],
    ] {
        let mut query = rig.query(vec![LeftoverKind::State]);
        query.agent_ids = Some(ids.clone());
        let listing = list_retired_leftovers(&rig, &rig, None, &query).unwrap();
        assert_eq!(
            listing.leftovers,
            if ids.contains(&id('a')) {
                vec![state_item('a', "runtime", 33)]
            } else {
                vec![]
            }
        );
        assert_eq!(listing.skipped, vec![]);
    }
}

#[test]
fn edge_list_missing_data() {
    let rig = Rig::fixture();
    rig.0.lock().unwrap().directories.remove(Path::new("data"));
    let listing = rig.list(vec![LeftoverKind::State]);
    assert_eq!(listing.leftovers, vec![]);
    assert_eq!(listing.totals, LeftoverTotals { count: 0, bytes: 0 });
}

#[test]
fn edge_list_unknown_status() {
    let rig = Rig::fixture();
    rig.0.lock().unwrap().records.get_mut("agents").unwrap()[0]
        .fields
        .insert("status".into(), string("UNKNOWN"));
    let listing = rig.list(vec![LeftoverKind::State]);
    assert_eq!(listing.leftovers, vec![]);
    assert_eq!(listing.skipped, vec![]);
}

#[path = "cleanup_cases/cases.rs"]
mod cleanup_cases;

#[test]
fn edge_remove_lock_unavailable() {
    let rig = Rig::fixture();
    rig.0.lock().unwrap().deny_lock = true;
    let result = rig.remove(vec![LeftoverKind::State], false);
    assert_eq!(result.removed, vec![]);
    assert_eq!(
        result.skipped,
        vec![SkippedLeftover {
            item: state_item('a', "runtime", 33),
            reason: CleanupSkipReason::NotOwnedByRetiredAgent
        }]
    );
    assert!(
        rig.0
            .lock()
            .unwrap()
            .directories
            .contains(&Rig::state_path('a', "runtime"))
    );
}

#[test]
fn retention_boundary_unavailable_skips_without_mutation() {
    use wefton_maintenance::ops_retention_data::{
        DataRetentionRequest, DataRetentionResult, RetentionSkip, prune_data_dir,
    };
    let rig = Rig::fixture();
    let request = DataRetentionRequest {
        data_dir: PathBuf::from("missing"),
        project: wefton_feature_ports::projects::ProjectRecord {
            id: "p".into(),
            name: "project".into(),
            repo: None,
            policy: JsonValue::Object(BTreeMap::new()),
            created_at: UNIX_EPOCH,
        },
        actor: "system".into(),
        dry_run: false,
        now: UNIX_EPOCH,
    };
    assert_eq!(
        prune_data_dir(&rig, &rig, &request),
        Ok(DataRetentionResult {
            dry_run: false,
            skipped: Some(RetentionSkip::FilesystemBoundaryUnavailable),
            reason: Some("unused fixture capability".into()),
            counts: BTreeMap::new(),
            plugin_state: None,
        })
    );
    assert_eq!(rig.0.lock().unwrap().writes, 0);
    assert_eq!(rig.0.lock().unwrap().records.get("retention-intents"), None);
}

#[test]
fn retention_empty_inventory_writes_no_intent() {
    use wefton_maintenance::ops_retention_data::{
        DataRetentionRequest, RetentionCount, prune_data_dir,
    };
    let rig = Rig::fixture();
    let request = DataRetentionRequest {
        data_dir: PathBuf::from("data"),
        project: wefton_feature_ports::projects::ProjectRecord {
            id: "p".into(),
            name: "project".into(),
            repo: None,
            policy: r15::resolved_policy(),
            created_at: UNIX_EPOCH,
        },
        actor: "system".into(),
        dry_run: false,
        now: UNIX_EPOCH,
    };
    let result = prune_data_dir(&rig, &rig, &request).unwrap();
    let count = RetentionCount {
        records: 0,
        bytes_before: 0,
        bytes_after: 0,
        expired: None,
    };
    assert_eq!(result.counts.len(), 15);
    assert!(result.counts.values().all(|value| *value == count));
    assert_eq!(result.counts["reports.unknown_owner"], count);
    assert_eq!(result.counts["dispatch_packs.pruned"], count);
    assert_eq!(result.counts["dispatch_packs.kept"], count);
    assert_eq!(rig.0.lock().unwrap().writes, 0);
    assert_eq!(rig.0.lock().unwrap().records.get("retention-intents"), None);
}

#[path = "retention_batch/cases.rs"]
mod retention_batch_cases;

#[allow(dead_code, unused_imports)]
#[path = "../../../feature-ports/tests/it/u_n01_graph_owner_support/mod.rs"]
mod graph_support;
#[path = "retention_batch/r15.rs"]
mod r15;
#[path = "retention_batch/r17.rs"]
mod r17;
#[path = "retention_batch/r19.rs"]
mod r19;
#[path = "retention_batch/n04.rs"]
mod retention_batch_n04;
#[path = "retention_batch/rig_filesystem.rs"]
mod rig_filesystem;

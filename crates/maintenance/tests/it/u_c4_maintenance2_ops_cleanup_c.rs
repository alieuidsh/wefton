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
    writes: usize,
    engine_calls: usize,
    reactivate: bool,
    deny_lock: bool,
    process_failure: bool,
    removal_failure: bool,
    keep_on_get: bool,
}

#[derive(Clone, Default)]
struct Rig(Arc<Mutex<Memory>>);

struct Boundary {
    rig: Rig,
    root: PathBuf,
}

struct Pin(EntryIdentity);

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

impl StorePort for Rig {
    fn commit_audited(
        &self,
        _changes: &[wefton_state_ports::store::AuditedChange],
        _obligations: &[wefton_state_ports::store::AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        unreachable!("commit_audited: not used by this unit")
    }
    fn get(&self, _collection: &str, _id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        let mut m = self.0.lock().unwrap();
        m.reads += 1;
        m.log.push(format!("read:{_id}"));
        if m.reactivate
            && _collection == "agents"
            && let Some(rows) = m.records.get_mut("agents")
        {
            for row in rows {
                if row.id == _id {
                    row.fields.insert("status".into(), string("BUSY"));
                }
            }
        }
        if m.keep_on_get
            && _collection == "agents"
            && let Some(rows) = m.records.get_mut("agents")
        {
            for row in rows.iter_mut().filter(|row| row.id == _id) {
                row.fields.insert("keepState".into(), JsonValue::Bool(true));
            }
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
        _collection: &str,
        _record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.0.lock().unwrap().writes += 1;
        Err(fixture_error())
    }
    fn update(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
        _mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.0.lock().unwrap().writes += 1;
        Err(fixture_error())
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
        _lock_file: &std::path::Path,
        _options: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        self.0.lock().unwrap().writes += 1;
        Err(fixture_error())
    }
}

impl FilesystemBoundary for Boundary {
    fn identity(&self) -> EntryIdentity {
        identity(EntryKind::Directory)
    }
    fn validate_for_launch(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn lease(
        &self,
        _relative: &std::path::Path,
        _options: &LeaseOptions,
    ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        Err(fixture_error())
    }
    fn stat(&self, _relative: &std::path::Path) -> Result<Option<EntryIdentity>, WeftonError> {
        let m = self.rig.0.lock().unwrap();
        let path = self.root.join(_relative);
        if m.links.contains_key(&path) {
            return Err(fixture_error());
        }
        Ok(if m.directories.contains(&path) {
            Some(identity(EntryKind::Directory))
        } else if m.files.contains_key(&path) {
            Some(identity(EntryKind::File))
        } else {
            None
        })
    }
    fn list(&self, _relative: &std::path::Path) -> Result<Vec<std::path::PathBuf>, WeftonError> {
        let m = self.rig.0.lock().unwrap();
        let path = self.root.join(_relative);
        let mut names = BTreeSet::new();
        for entry in m
            .directories
            .iter()
            .chain(m.files.keys())
            .chain(m.links.keys())
        {
            if entry.parent() == Some(path.as_path())
                && let Some(name) = entry.file_name()
            {
                names.insert(PathBuf::from(name));
            }
        }
        Ok(names.into_iter().collect())
    }
    fn list_entries(&self, _relative: &std::path::Path) -> Result<Vec<ListedEntry>, WeftonError> {
        Err(fixture_error())
    }
    fn read(&self, _relative: &std::path::Path) -> Result<Vec<u8>, WeftonError> {
        self.rig
            .0
            .lock()
            .unwrap()
            .files
            .get(&self.root.join(_relative))
            .cloned()
            .ok_or_else(fixture_error)
    }
    fn read_bounded(
        &self,
        _relative: &std::path::Path,
        _max_bytes: usize,
    ) -> Result<Vec<u8>, WeftonError> {
        Err(fixture_error())
    }
    fn create_file(
        &self,
        _relative: &std::path::Path,
        _bytes: &[u8],
        _permissions: u32,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        self.rig
            .0
            .lock()
            .unwrap()
            .log
            .push("filesystem_mutation_attempt".into());
        Err(fixture_error())
    }
    fn create_directory(
        &self,
        _relative: &std::path::Path,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        self.rig
            .0
            .lock()
            .unwrap()
            .log
            .push("filesystem_mutation_attempt".into());
        Err(fixture_error())
    }
    fn read_link(
        &self,
        _relative: &std::path::Path,
    ) -> Result<Option<std::path::PathBuf>, WeftonError> {
        Ok(self
            .rig
            .0
            .lock()
            .unwrap()
            .links
            .get(&self.root.join(_relative))
            .cloned())
    }
    fn create_symlink(
        &self,
        _relative: &std::path::Path,
        _target: &std::path::Path,
        _directory: bool,
    ) -> Result<(), WeftonError> {
        self.rig
            .0
            .lock()
            .unwrap()
            .log
            .push("filesystem_mutation_attempt".into());
        Err(fixture_error())
    }
    fn remove_link(&self, _relative: &std::path::Path) -> Result<(), WeftonError> {
        self.rig
            .0
            .lock()
            .unwrap()
            .log
            .push("filesystem_mutation_attempt".into());
        Err(fixture_error())
    }
    fn remove_tree(&self, _relative: &std::path::Path) -> Result<(), WeftonError> {
        self.rig
            .0
            .lock()
            .unwrap()
            .log
            .push("filesystem_mutation_attempt".into());
        Err(fixture_error())
    }
    fn remove_tree_expect(
        &self,
        _relative: &std::path::Path,
        _expected: &EntryIdentity,
    ) -> Result<bool, WeftonError> {
        assert_eq!(_expected, &identity(EntryKind::Directory));
        let mut m = self.rig.0.lock().unwrap();
        let path = self.root.join(_relative);
        if m.removal_failure {
            return Err(fixture_error());
        }
        m.log.push(format!("delete:{}", path.display()));
        let existed = m.directories.contains(&path);
        Rig::erase(&mut m, &path);
        Ok(existed)
    }
    fn acquire_owned(
        &self,
        _relative: &std::path::Path,
        _expected: &EntryIdentity,
        _ownership_ref: &str,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        self.rig
            .0
            .lock()
            .unwrap()
            .log
            .push("filesystem_mutation_attempt".into());
        Err(fixture_error())
    }
    fn new_child_destination(
        &self,
        _relative: &std::path::Path,
    ) -> Result<Box<dyn RenameDestination>, WeftonError> {
        self.rig
            .0
            .lock()
            .unwrap()
            .log
            .push("filesystem_mutation_attempt".into());
        Err(fixture_error())
    }
    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

impl ProcessPort for Rig {
    fn git_runner(&self) -> &dyn wefton_execution_ports::process::GitRunPort {
        &crate::plain_git::PlainGit
    }

    fn wait_exit(
        &self,
        _tree: &ProcessTreeIdentity,
        _deadline: &PlatformDeadline,
    ) -> Result<Option<ChildExit>, WeftonError> {
        Ok(Some(ChildExit {
            exit_code: Some(0),
            signal: None,
        }))
    }
    fn spawn_detached(
        &self,
        _request: &ProcessSpawnRequest,
    ) -> Result<ProcessTreeIdentity, WeftonError> {
        Err(fixture_error())
    }
    fn spawn(&self, _request: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        let mut m = self.0.lock().unwrap();
        if m.process_failure {
            return Err(fixture_error());
        }
        m.calls
            .push((_request.command.clone(), _request.argv.clone()));
        assert_eq!(_request.deadline.remaining_ms, 5000);
        let path = PathBuf::from(&_request.argv[1]);
        let op = _request.argv[2].as_str();
        let output = if op == "status" {
            if m.dirty.contains(&path) {
                " M uncommitted.txt\n".to_string()
            } else {
                String::new()
            }
        } else if op == "rev-parse" {
            // `rev-parse --verify <kept ref>` answers the kept commit: the
            // ref's last component. Plain `rev-parse HEAD` answers the head.
            if _request.argv.get(3).is_some_and(|arg| arg == "--verify") {
                let name = _request.argv.get(4).cloned().unwrap_or_default();
                format!("{}\n", name.rsplit('/').next().unwrap_or(""))
            } else {
                "0123456789abcdef0123456789abcdef01234567\n".to_string()
            }
        } else if op == "add" || op == "ls-files" || op == "update-ref" {
            // The dirty-worktree keep: stage, prove no submodule, record.
            String::new()
        } else if op == "write-tree" {
            "102030405060708090a0b0c0d0e0f101112131415\n".to_string()
        } else if op == "-c" {
            // `commit-tree` with the wefton identity flags.
            assert!(_request.argv.contains(&"commit-tree".to_string()));
            "c0ffee0123456789abcdef0123456789abcdef0001\n".to_string()
        } else if op == "branch" {
            if _request.argv.get(3).is_some_and(|arg| arg == "-r") {
                "origin/main\n".to_string()
            } else if _request
                .argv
                .get(3)
                .is_some_and(|arg| arg == "--show-current")
            {
                m.branches.get(&path).cloned().unwrap_or_default()
            } else {
                let name = _request.argv.get(4);
                m.branches.retain(|_, branch| Some(&*branch) != name);
                String::new()
            }
        } else if op == "worktree" {
            let target = PathBuf::from(_request.argv.last().unwrap());
            let target = target
                .strip_prefix("/fixture/data")
                .unwrap_or(&target)
                .to_path_buf();
            m.log.push(format!("delete:{}", target.display()));
            Rig::erase(&mut m, &target);
            String::new()
        } else {
            panic!("unexpected git operation")
        };
        Ok(ChildHandle {
            tree: tree(),
            stdin: Box::new(Cursor::new(Vec::new())),
            stdout: Box::new(Cursor::new(output.into_bytes())),
            stderr: Box::new(Cursor::new(b"fixture stderr".to_vec())),
        })
    }
    fn check_fresh_identity(
        &self,
        _request: &TreeLivenessRequest,
    ) -> Result<TreeLivenessResult, WeftonError> {
        Err(fixture_error())
    }
    fn sample_activity(
        &self,
        _tree: &ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        Err(fixture_error())
    }
    fn close_tree(&self, _request: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> {
        Ok(TreeCloseResult {
            interface_revision: _request.interface_revision.clone(),
            schema_version: _request.schema_version,
            request_id: _request.request_id.clone(),
            scope: _request.scope.clone(),
            reason_code: "fixture".into(),
            status: TreeCloseStatus::VerifiedDead,
            tree_id: _request.tree.tree_id.clone(),
            verified_scopes: vec![],
            unconfirmed_scopes: vec![],
            exit_code: Some(0),
            signal: None,
            pending_operation_id: None,
        })
    }
}

fn outside_link(rig: &Rig) -> PathBuf {
    let path = Rig::state_path('a', "runtime");
    let mut m = rig.0.lock().unwrap();
    Rig::erase(&mut m, &path);
    m.links.insert(path.clone(), "outside".into());
    m.files
        .insert(Path::new("outside").join("keep.txt"), b"keep".to_vec());
    path
}

#[test]
fn f4_list_worktree_dirty_flag_and_sharers() {
    let rig = Rig::fixture();
    rig.worktrees();
    let listing = rig.list(vec![LeftoverKind::Worktree]);
    assert_eq!(
        listing
            .leftovers
            .iter()
            .map(|i| (i.agent_id.clone(), i.dirty))
            .collect::<Vec<_>>(),
        vec![(Some(id('a')), Some(false)), (Some(id('b')), Some(true))]
    );
    assert_eq!(listing.leftovers[1].agent_ids, vec![id('b'), id('c')]);
    assert_eq!(listing.leftovers[0].bytes, None);
    assert_eq!(listing.leftovers[1].bytes, None);
    assert_eq!(listing.skipped, vec![]);
}

#[test]
fn f4_list_long_state_path_bytes() {
    let rig = Rig::fixture();
    let runtime = "r".repeat(220);
    let path = rig.state_folder('a', &runtime, 33);
    assert!(path.as_os_str().len() > 260);
    rig.0
        .lock()
        .unwrap()
        .files
        .insert(path.join("extra.bin"), vec![b'y'; 14]);
    let listing = rig.list(vec![LeftoverKind::State]);
    let item = listing
        .leftovers
        .iter()
        .find(|i| i.path.as_ref() == Some(&path))
        .unwrap();
    assert_eq!(item, &state_item('a', &runtime, 47));
}

#[test]
fn f4_remove_model_actor_refused() {
    let rig = Rig::fixture();
    let mut request = rig.request(vec![LeftoverKind::State], false);
    request.actor = "model:atlas".into();
    let error = remove_retired_leftovers(&rig, &rig, None, &rig, &request).unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(
        error.details.get("reason"),
        Some(&string("leader_required"))
    );
}

#[test]
fn f4_remove_force_model_and_agent_refused() {
    let rig = Rig::fixture();
    let mut request = rig.request(vec![LeftoverKind::State], true);
    request.actor = "human:op".into();
    let result = remove_retired_leftovers(&rig, &rig, None, &rig, &request)
        .unwrap_or_else(|_| panic!("a person force-cleans"));
    assert_eq!(result.failed, 0);
    for actor in ["model:atlas".to_string(), format!("agent:{}", id('a'))] {
        let rig = Rig::fixture();
        let mut request = rig.request(vec![LeftoverKind::State], true);
        request.actor = actor;
        let error = remove_retired_leftovers(&rig, &rig, None, &rig, &request).unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert_eq!(
            error.details.get("reason"),
            Some(&string("leader_required"))
        );
    }
}

#[test]
fn f4_remove_agent_actor_forbidden() {
    let rig = Rig::fixture();
    let mut request = rig.request(vec![LeftoverKind::State], false);
    request.actor = format!("agent:{}", id('a'));
    let error = remove_retired_leftovers(&rig, &rig, None, &rig, &request).unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert!(
        error.details.get("reason") == Some(&string("leader_required")),
        "human-only reason"
    );
    let m = rig.0.lock().unwrap();
    // Scope list plus the lease row: the agent row is never read.
    assert_eq!(m.reads, 2);
    assert_eq!(m.writes, 0);
    assert_eq!(m.engine_calls, 0);
    assert!(m.events.is_empty(), "no audit appends");
    assert_eq!(m.calls, vec![]);
    assert_eq!(m.log, vec!["read:p".to_string()]);
    assert_eq!(
        m.files[&Rig::state_path('a', "runtime").join("state.bin")],
        vec![b'x'; 33]
    );
}

#[test]
fn f4_remove_then_listing_is_empty() {
    let rig = Rig::fixture();
    rig.worktrees();
    let result = rig.remove(vec![LeftoverKind::State, LeftoverKind::Worktree], true);
    assert_eq!(
        result
            .removed
            .iter()
            .map(|r| (r.item.kind.clone(), r.item.agent_id.clone()))
            .collect::<Vec<_>>(),
        vec![
            (LeftoverKind::State, Some(id('a'))),
            (LeftoverKind::Worktree, Some(id('a'))),
            (LeftoverKind::Worktree, Some(id('b')))
        ]
    );
    assert_eq!(result.failed, 0);
    assert_eq!(
        rig.list(vec![LeftoverKind::State, LeftoverKind::Worktree])
            .leftovers,
        vec![]
    );
    assert_eq!(
        rig.0.lock().unwrap().files[&Rig::state_path('d', "runtime").join("state.bin")],
        vec![b'x'; 7]
    );
}

#[test]
fn f4_remove_link_outside_keeps_outside_file() {
    let rig = Rig::fixture();
    let path = outside_link(&rig);
    let result = rig.remove(vec![LeftoverKind::State], false);
    let mut item = state_item('a', "runtime", 33);
    item.bytes = None;
    assert_eq!(result.removed, vec![]);
    assert_eq!(result.failed, 0);
    assert_eq!(
        result.skipped,
        vec![SkippedLeftover {
            item,
            reason: CleanupSkipReason::OutsideDataDir
        }]
    );
    let m = rig.0.lock().unwrap();
    assert_eq!(m.files[&Path::new("outside").join("keep.txt")], b"keep");
    assert_eq!(m.links[&path], PathBuf::from("outside"));
    assert!(
        item_events(&m.events).is_empty(),
        "no per-item audit appends"
    );
}

#[test]
fn f4_remove_agent_ids_narrows_scope() {
    let rig = Rig::fixture();
    rig.state_folder('b', "runtime", 14);
    rig.0
        .lock()
        .unwrap()
        .records
        .get_mut("agents")
        .unwrap()
        .push(agent('b', "RETIRED", None));
    let mut request = rig.request(vec![LeftoverKind::State], false);
    request.agent_ids = Some(vec![id('a')]);
    let result = remove_retired_leftovers(&rig, &rig, None, &rig, &request).unwrap();
    assert_state_removal(&result, state_item('a', "runtime", 33));
    let m = rig.0.lock().unwrap();
    assert!(!m.directories.contains(&Rig::state_path('a', "runtime")));
    assert_eq!(
        m.files[&Rig::state_path('b', "runtime").join("state.bin")],
        vec![b'x'; 14]
    );
}

#[test]
fn f4_remove_long_state_path() {
    let rig = Rig::fixture();
    let runtime = "r".repeat(220);
    let path = rig.state_folder('a', &runtime, 33);
    assert!(path.as_os_str().len() > 260);
    let result = rig.remove(vec![LeftoverKind::State], false);
    assert_eq!(
        result
            .removed
            .iter()
            .map(|r| r.item.path.clone())
            .collect::<Vec<_>>(),
        vec![Some(path.clone()), Some(Rig::state_path('a', "runtime"))]
    );
    assert_eq!(result.failed, 0);
    assert!(!rig.0.lock().unwrap().directories.contains(&path));
}

include!("cleanup_cases/r15.rs");

#[path = "cleanup_cases/common_ports.rs"]
mod common_ports;

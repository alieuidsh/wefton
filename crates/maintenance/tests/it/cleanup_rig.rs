use std::collections::{BTreeMap, BTreeSet};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};
use wefton_contracts::platform_records::{PlatformDeadline, PlatformScope};
use wefton_contracts::platform_tree_records::*;
use wefton_execution_ports::process::*;
use wefton_feature_ports::agents::*;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_maintenance::ops_cleanup::*;
use wefton_state_ports::audit::*;
use wefton_state_ports::filesystem::*;
use wefton_state_ports::store::*;
#[derive(Default)]
pub struct Memory {
    pub records: BTreeMap<String, Vec<StoredRecord>>,
    pub directories: BTreeSet<PathBuf>,
    pub files: BTreeMap<PathBuf, Vec<u8>>,
    pub links: BTreeMap<PathBuf, PathBuf>,
    pub dirty: BTreeSet<PathBuf>,
    pub branches: BTreeMap<PathBuf, String>,
    pub calls: Vec<(String, Vec<String>)>,
    pub events: Vec<JsonValue>,
    pub log: Vec<String>,
    pub reads: usize,
    pub writes: usize,
    pub engine_calls: usize,
    pub reactivate: bool,
    pub process_failure: bool,
    pub deny_lock: bool,
}
#[derive(Clone, Default)]
pub struct Rig(pub Arc<Mutex<Memory>>);
pub struct Boundary {
    pub rig: Rig,
    pub root: PathBuf,
}
pub struct Lock {
    pub rig: Rig,
    pub id: String,
}
pub struct Pin(pub EntryIdentity);
impl Rig {
    pub fn erase(m: &mut Memory, path: &Path) {
        m.directories.retain(|p| !p.starts_with(path));
        m.files.retain(|p, _| !p.starts_with(path));
    }
    pub fn fixture() -> Self {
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
    pub fn list(&self, kinds: Vec<LeftoverKind>) -> LeftoverListing {
        list_retired_leftovers(self, self, None, &self.query(kinds)).unwrap()
    }
    pub fn query(&self, kinds: Vec<LeftoverKind>) -> LeftoverQuery {
        LeftoverQuery {
            data_dir: "data".into(),
            project_id: None,
            agent_ids: None,
            kinds,
        }
    }
    pub fn remove(&self, kinds: Vec<LeftoverKind>, force: bool) -> CleanupResult {
        remove_retired_leftovers(self, self, None, self, &self.request(kinds, force)).unwrap()
    }
    pub fn request(&self, kinds: Vec<LeftoverKind>, force: bool) -> RemovalRequest {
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
    pub fn state_folder(&self, letter: char, runtime: &str, bytes: usize) -> PathBuf {
        let path = Self::state_path(letter, runtime);
        let mut m = self.0.lock().unwrap();
        for parent in path.ancestors() {
            m.directories.insert(parent.to_path_buf());
        }
        m.files.insert(path.join("state.bin"), vec![b'x'; bytes]);
        path
    }
    pub fn state_path(letter: char, runtime: &str) -> PathBuf {
        Path::new("data")
            .join("plugin-state")
            .join(runtime)
            .join(id(letter))
    }
    pub fn worktrees(&self) {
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
}
pub fn agent(letter: char, status: &str, worktree: Option<&Path>) -> StoredRecord {
    let mut fields = BTreeMap::from([
        ("projectId".into(), string("p")),
        ("name".into(), string(&letter.to_string())),
        ("role".into(), string("worker")),
        ("runtimePluginId".into(), string("runtime")),
        ("status".into(), string(status)),
        ("createdAt".into(), string("2026-01-01T00:00:00.000Z")),
        ("currentTurn".into(), JsonValue::Null),
        ("modelId".into(), string("fixture-model")),
        (
            "modelSelection".into(),
            JsonValue::Object(BTreeMap::from([
                ("model".into(), string("explicit")),
                ("effort".into(), string("explicit")),
            ])),
        ),
        ("effort".into(), string("high")),
        ("parentAgentId".into(), JsonValue::Null),
        ("spawnedByAgentId".into(), JsonValue::Null),
        ("permissions".into(), JsonValue::Array(vec![])),
        ("worktreeOf".into(), JsonValue::Null),
        ("purpose".into(), JsonValue::Null),
        ("options".into(), JsonValue::Null),
        ("refs".into(), JsonValue::Array(vec![])),
        (
            "retiredAt".into(),
            if status == "RETIRED" {
                string("2026-01-02T00:00:00.000Z")
            } else {
                JsonValue::Null
            },
        ),
        (
            "retiredBy".into(),
            if status == "RETIRED" {
                string("human:owner")
            } else {
                JsonValue::Null
            },
        ),
    ]);
    fields.insert(
        "worktree".into(),
        worktree
            .map(|p| string(p.to_str().unwrap()))
            .unwrap_or(JsonValue::Null),
    );
    StoredRecord {
        id: id(letter),
        version: 2,
        fields,
    }
}
pub fn tree() -> ProcessTreeIdentity {
    ProcessTreeIdentity {
        interface_revision: "I04".into(),
        schema_version: 1,
        request_id: "cleanup".into(),
        scope: PlatformScope {
            os: "fixture".into(),
            user_identity: "fixture".into(),
            data_dir_identity: "data".into(),
            project_id: Some("p".into()),
        },
        reason_code: "fixture".into(),
        tree_id: "git-fixture".into(),
        work_identity_ref: String::new(),
        owner_epoch: 1,
        boot_identity: "fixture-boot".into(),
        root_pid: 1,
        root_start_identity: "fixture-start".into(),
        supervision_ref: "fixture".into(),
        supervision_mechanism: SupervisionMechanism::PlatformNative,
        assignment_status: AssignmentStatus::Verified,
        mechanism_evidence_ref: "fixture".into(),
        lifecycle_claim_ref: "fixture".into(),
        backend_invocation_id: "fixture".into(),
        launch_version_ref: "fixture".into(),
        created_at: UNIX_EPOCH,
        last_verified_at: UNIX_EPOCH,
    }
}
pub fn state_item(letter: char, runtime: &str, bytes: u64) -> LeftoverItem {
    LeftoverItem {
        kind: LeftoverKind::State,
        agent_id: Some(id(letter)),
        agent_name: Some(letter.to_string()),
        project_id: Some("p".into()),
        agent_ids: vec![],
        runtime: Some(runtime.into()),
        path: Some(Rig::state_path(letter, runtime)),
        name: None,
        run_scoped: None,
        repo: None,
        dirty: None,
        bytes: Some(bytes),
    }
}
pub fn fixture_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "unused fixture capability".into(),
        details: BTreeMap::new(),
    }
}
pub fn identity(kind: EntryKind) -> EntryIdentity {
    EntryIdentity {
        device: 1,
        inode: 1,
        birth_time: UNIX_EPOCH,
        kind,
    }
}
pub fn string(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}
pub fn id(letter: char) -> String {
    format!("agent_{}", letter.to_string().repeat(32))
}
pub fn assert_state_removal(result: &CleanupResult, item: LeftoverItem) {
    assert_eq!(
        result.removed,
        vec![RemovedLeftover {
            item,
            branch: None,
            kept: vec![],
        }]
    );
    assert_eq!(result.skipped, vec![]);
    assert_eq!(result.failed, 0);
}
pub fn display_listing() -> LeftoverListing {
    LeftoverListing {
        data_dir: "data".into(),
        project_id: None,
        agents: vec![],
        leftovers: vec![state_item('a', "runtime", 33)],
        skipped: vec![],
        volumes_checked: true,
        totals: LeftoverTotals {
            count: 1,
            bytes: 33,
        },
    }
}
pub fn item_events(events: &[JsonValue]) -> Vec<JsonValue> {
    events
        .iter()
        .filter(|event| {
            !matches!(event, JsonValue::Object(fields)
                if fields.get("action") == Some(&JsonValue::String("cleanup.summary".into())))
        })
        .cloned()
        .collect()
}
pub fn outside_link(rig: &Rig) -> PathBuf {
    let path = Rig::state_path('a', "runtime");
    let mut m = rig.0.lock().unwrap();
    Rig::erase(&mut m, &path);
    m.links.insert(path.clone(), "outside".into());
    m.files
        .insert(Path::new("outside").join("keep.txt"), b"keep".to_vec());
    path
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
        } else if op == "branch" {
            if _request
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

#[path = "cleanup_cases/common_ports.rs"]
mod common_ports;

#[path = "cleanup_cases/store_boundary.rs"]
mod store_boundary;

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
    reactivate: bool,
    deny_lock: bool,
    process_failure: bool,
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

#[test]
fn f4_remove_dirty_worktree_needs_force() {
    let rig = Rig::fixture();
    rig.worktrees();
    let result = rig.remove(vec![LeftoverKind::Worktree], false);
    assert_eq!(
        result
            .removed
            .iter()
            .map(|r| (r.item.agent_id.clone(), r.branch.clone()))
            .collect::<Vec<_>>(),
        vec![(Some(id('a')), Some("clean".into()))]
    );
    assert_eq!(
        result
            .skipped
            .iter()
            .map(|s| (s.item.agent_id.clone(), s.reason.clone()))
            .collect::<Vec<_>>(),
        vec![(Some(id('b')), CleanupSkipReason::Dirty)]
    );
    assert_eq!(result.failed, 0);
    let m = rig.0.lock().unwrap();
    assert!(
        !m.directories
            .contains(&Path::new("data").join("worktrees").join("a"))
    );
    assert!(
        m.directories
            .contains(&Path::new("data").join("worktrees").join("b"))
    );
}

#[test]
fn f4_remove_force_takes_dirty_keeps_branches() {
    let rig = Rig::fixture();
    rig.worktrees();
    let result = rig.remove(vec![LeftoverKind::Worktree], true);
    assert_eq!(
        result
            .removed
            .iter()
            .map(|r| (r.item.agent_id.clone(), r.branch.clone()))
            .collect::<Vec<_>>(),
        vec![
            (Some(id('a')), Some("clean".into())),
            (Some(id('b')), Some("dirty".into()))
        ]
    );
    assert_eq!(result.skipped, vec![]);
    assert_eq!(result.failed, 0);
    // The dirty worktree's uncommitted work is kept in a ref first;
    // the clean one needs no keep.
    let kept: Vec<_> = result
        .removed
        .iter()
        .map(|r| (r.item.agent_id.clone(), r.kept.clone()))
        .collect();
    assert_eq!(kept[0].0, Some(id('a')));
    assert!(kept[0].1.is_empty(), "clean worktree keeps nothing");
    assert_eq!(kept[1].0, Some(id('b')));
    assert_eq!(kept[1].1.len(), 1, "dirty worktree keeps one ref");
    let name = &kept[1].1[0];
    assert!(
        name.starts_with("refs/wefton/kept/"),
        "kept under the wefton prefix: {name}"
    );
    assert!(
        name.ends_with(&format!(
            "/{}/c0ffee0123456789abcdef0123456789abcdef0001",
            id('b')
        )),
        "kept ref names the agent and the snapshot: {name}"
    );
    let m = rig.0.lock().unwrap();
    // The ref is recorded before the folder goes.
    let positions: Vec<_> = m
        .calls
        .iter()
        .filter_map(|(_, args)| {
            (args.get(2).map(String::as_str) == Some("update-ref"))
                .then_some("keep")
                .or((args.get(2).map(String::as_str) == Some("worktree")).then_some("remove"))
        })
        .collect();
    assert_eq!(positions, vec!["remove", "keep", "remove"]);
    assert!(
        m.branches.values().cloned().collect::<BTreeSet<_>>()
            == BTreeSet::from(["clean".into(), "dirty".into()]),
        "both branches kept"
    );
    assert!(
        !m.directories
            .contains(&Path::new("data").join("worktrees").join("b"))
    );
    let removals: Vec<_> = m
        .calls
        .iter()
        .filter(|(_, args)| args[2] == "worktree")
        .collect();
    assert_eq!(
        removals
            .iter()
            .map(|(_, args)| args.clone())
            .collect::<Vec<_>>(),
        vec![
            vec![
                String::from("-C"),
                "repo".into(),
                "worktree".into(),
                "remove".into(),
                "--force".into(),
                Path::new("/fixture/data")
                    .join("data")
                    .join("worktrees")
                    .join("a")
                    .to_str()
                    .unwrap()
                    .into()
            ],
            vec![
                String::from("-C"),
                "repo".into(),
                "worktree".into(),
                "remove".into(),
                "--force".into(),
                Path::new("/fixture/data")
                    .join("data")
                    .join("worktrees")
                    .join("b")
                    .to_str()
                    .unwrap()
                    .into()
            ]
        ]
    );
}

#[test]
#[rustfmt::skip]
fn f4_remove_worktree_audit_two_events() {
    let rig = Rig::fixture();
    rig.worktrees();
    let result = rig.remove(vec![LeftoverKind::Worktree], true);
    assert_eq!(result.failed, 0);
    assert_eq!(result.removed.iter().map(|r| (r.item.agent_id.clone(), r.branch.clone())).collect::<Vec<_>>(), vec![(Some(id('a')), Some("clean".into())), (Some(id('b')), Some("dirty".into()))]);
    let event = |action: &str, data| JsonValue::Object(BTreeMap::from([
        ("actor".into(), string("human:owner")), ("action".into(), string(action)),
        ("scope".into(), JsonValue::Null), ("correlationId".into(), JsonValue::Null),
        ("data".into(), JsonValue::Object(data)),
    ]));
    // The dirty worktree's outcome names where its work survives.
    let kept = result.removed.iter().find(|r| r.item.agent_id.as_deref() == Some(id('b').as_str())).map(|r| r.kept.clone()).unwrap();
    assert_eq!(kept.len(), 1);
    let repo_word = if cfg!(windows) { wefton_foundation::next_command::quote_powershell("repo", true) } else { wefton_foundation::next_command::quote_posix("repo", true) };
    let restore = format!("git -C {repo_word} branch {} {}", wefton_foundation::next_command::quote(&format!("wefton-restored/{}/0", id('b'))), wefton_foundation::next_command::quote(&kept[0]));
    let mut expected = Vec::new();
    for letter in ['a', 'b'] {
        let path = PathBuf::from("data").join("worktrees").join(letter.to_string());
        let common = BTreeMap::from([("agentId".into(), string(&id(letter))), ("kind".into(), string("worktree")), ("path".into(), string(path.to_str().unwrap()))]);
        let mut intent = common.clone();
        intent.extend(BTreeMap::from([("device".into(), string("1")), ("inode".into(), string("1")), ("birthTime".into(), string(&format!("{:?}", UNIX_EPOCH))), ("head".into(), string("0123456789abcdef0123456789abcdef01234567"))]));
        let mut outcome = common;
        outcome.insert("result".into(), string("removed"));
        if letter == 'b' {
            outcome.insert("keptRefs".into(), JsonValue::Array(vec![string(&kept[0])]));
            outcome.insert("restore".into(), JsonValue::Array(vec![string(&restore)]));
        }
        expected.extend([event("cleanup.intent", intent), event("cleanup.outcome", outcome)]);
    }
    assert_eq!(item_events(&rig.0.lock().unwrap().events), expected);
}

#[test]
fn f4_remove_holds_agent_lifecycle_lock() {
    let rig = Rig::fixture();
    let result = rig.remove(vec![LeftoverKind::State], false);
    assert_state_removal(&result, state_item('a', "runtime", 33));
    assert!(
        rig.0.lock().unwrap().log
            == vec![
                format!("lock:{}", id('a')),
                format!("read:{}", id('a')),
                format!("delete:{}", Rig::state_path('a', "runtime").display()),
                format!("release:{}", id('a'))
            ],
        "lock covers fresh read and deletion"
    );
}

#[path = "cleanup_cases/common_ports.rs"]
mod common_ports;

#[path = "cleanup_cases/store_boundary.rs"]
mod store_boundary;

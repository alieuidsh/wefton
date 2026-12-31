use super::cleanup_rig::{
    agent, assert_state_removal, display_listing, fixture_error, id, identity, state_item, string,
    tree,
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
    git_directories: Vec<(PathBuf, PathBuf)>,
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
    fn query(&self, kinds: Vec<LeftoverKind>) -> LeftoverQuery {
        LeftoverQuery {
            data_dir: "data".into(),
            project_id: None,
            agent_ids: None,
            kinds,
        }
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
        let effective = _request.cwd.join(&_request.argv[1]);
        m.git_directories
            .push((_request.cwd.clone(), effective.clone()));
        assert_eq!(_request.deadline.remaining_ms, 5000);
        let path = effective
            .strip_prefix("/fixture/data")
            .unwrap_or(&effective)
            .to_path_buf();
        let op = _request.argv[2].as_str();
        let output = if op == "status" {
            if m.dirty.contains(&path) {
                " M uncommitted.txt\n".to_string()
            } else {
                String::new()
            }
        } else if op == "rev-parse" {
            "0123456789abcdef0123456789abcdef01234567\n".to_string()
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
            let target = effective.join(_request.argv.last().unwrap());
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

fn relocate(rig: &Rig, root: &Path) {
    let mut m = rig.0.lock().unwrap();
    let rewrite = |p: &Path| {
        p.strip_prefix("data")
            .map(|p| root.join(p))
            .unwrap_or_else(|_| p.to_path_buf())
    };
    m.directories = m.directories.iter().map(|p| rewrite(p)).collect();
    m.files = m
        .files
        .iter()
        .map(|(p, b)| (rewrite(p), b.clone()))
        .collect();
}

#[test]
fn edge_remove_filters() {
    for ids in [
        vec![],
        vec![String::new()],
        vec!["   ".into()],
        vec!["未知".into()],
        vec![id('a'), id('a')],
    ] {
        let rig = Rig::fixture();
        let mut request = rig.request(vec![LeftoverKind::State], false);
        request.agent_ids = Some(ids.clone());
        let result = remove_retired_leftovers(&rig, &rig, None, &rig, &request).unwrap();
        assert_eq!(
            result.removed,
            if ids.contains(&id('a')) {
                vec![RemovedLeftover {
                    item: state_item('a', "runtime", 33),
                    branch: None,
                    kept: vec![],
                }]
            } else {
                vec![]
            }
        );
        assert_eq!(result.skipped, vec![]);
        assert_eq!(result.failed, 0);
    }
    for kinds in [vec![], vec![LeftoverKind::State, LeftoverKind::State]] {
        let rig = Rig::fixture();
        let result = rig.remove(kinds.clone(), false);
        assert_eq!(
            result.removed,
            if kinds.is_empty() {
                vec![]
            } else {
                vec![RemovedLeftover {
                    item: state_item('a', "runtime", 33),
                    branch: None,
                    kept: vec![],
                }]
            }
        );
        assert_eq!(result.failed, 0);
    }
}

#[test]
fn edge_git_paths() {
    for value in ["", "   ", "資料", "data"] {
        for (repo, path) in [(value, "worktree space"), ("repository space", value)] {
            let rig = Rig::fixture();
            assert_eq!(
                remove_git_worktree(&rig, Path::new(repo), Path::new(path), false),
                Ok(())
            );
            assert!(
                rig.0.lock().unwrap().calls
                    == vec![
                        (
                            "git".into(),
                            vec![
                                "-C".into(),
                                path.into(),
                                "status".into(),
                                "--porcelain".into()
                            ]
                        ),
                        (
                            "git".into(),
                            vec![
                                "-C".into(),
                                repo.into(),
                                "worktree".into(),
                                "remove".into(),
                                "--force".into(),
                                path.into()
                            ]
                        )
                    ],
                "git paths remain separate argv values"
            );
        }
    }
}

#[test]
fn edge_git_process_unavailable() {
    let rig = Rig::fixture();
    rig.0.lock().unwrap().process_failure = true;
    let error = remove_git_worktree(
        &rig,
        Path::new("repository space"),
        Path::new("worktree space"),
        false,
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(
        error.message == "unused fixture capability",
        "spawn error propagates unchanged"
    );
    assert_eq!(rig.0.lock().unwrap().calls, vec![]);
}

#[test]
fn edge_format_text_fields() {
    for value in ["", "   ", "資料", "data"] {
        let mut listing = display_listing();
        listing.data_dir = value.into();
        assert!(
            format_leftovers(&listing, "C")[0] == format!("Leftovers in {value}:"),
            "data directory spelling"
        );
        listing = display_listing();
        listing.project_id = Some(value.into());
        assert!(
            format_leftovers(&listing, "C")[0] == format!("Leftovers in data (project {value}):"),
            "project spelling"
        );
        assert!(
            format_leftovers(&display_listing(), value).last().unwrap() == &format!("  {value}"),
            "command spelling"
        );
        listing = display_listing();
        listing.leftovers[0].agent_name = Some(value.into());
        assert!(
            format_leftovers(&listing, "C")[1]
                == format!(
                    "  {value} ({}): state folder {} (33 B)",
                    id('a'),
                    Rig::state_path('a', "runtime").display()
                ),
            "agent name spelling"
        );
    }
    let mut listing = display_listing();
    listing.leftovers[0].bytes = None;
    assert!(
        format_leftovers(&listing, "C")[1].ends_with("(size not measured)"),
        "absent item bytes"
    );
    listing.leftovers[0].bytes = Some(0);
    assert!(
        format_leftovers(&listing, "C")[1].ends_with("(0 B)"),
        "zero item bytes"
    );
    listing.leftovers[0].agent_name = None;
    assert!(
        format_leftovers(&listing, "C")[1].starts_with(&format!("  {} ({})", id('a'), id('a'))),
        "id fallback"
    );
    listing.leftovers[0].agent_id = None;
    assert!(
        format_leftovers(&listing, "C")[1].starts_with("  null (null):"),
        "absent label fallback"
    );
}

#[test]
fn edge_data_paths() {
    let rig = Rig::fixture();
    assert_eq!(
        rig.real_path(Path::new(".")).unwrap(),
        PathBuf::from("/fixture/data")
    );
    assert_eq!(
        rig.real_path(Path::new("child")).unwrap(),
        PathBuf::from("/fixture/data").join("child")
    );
    assert_eq!(
        rig.real_path(Path::new("/outside")).unwrap(),
        PathBuf::from("/outside")
    );
    for value in [".", "   ", "資料", "data"] {
        let rig = Rig::fixture();
        let root = Path::new(value);
        relocate(&rig, root);
        let mut query = rig.query(vec![LeftoverKind::State]);
        query.data_dir = root.to_path_buf();
        let listing = list_retired_leftovers(&rig, &rig, None, &query).unwrap();
        let mut expected = state_item('a', "runtime", 33);
        expected.path = Some(root.join("plugin-state").join("runtime").join(id('a')));
        assert_eq!(listing.leftovers, vec![expected.clone()]);
        assert!(listing.skipped.is_empty());
        assert_eq!(listing.totals.count, 1);
        assert_eq!(listing.totals.bytes, 33);
        let mut request = rig.request(vec![LeftoverKind::State], false);
        request.data_dir = root.to_path_buf();
        let result = remove_retired_leftovers(&rig, &rig, None, &rig, &request).unwrap();
        assert_state_removal(&result, expected);
        assert!(
            !rig.0
                .lock()
                .unwrap()
                .directories
                .contains(&root.join("plugin-state").join("runtime").join(id('a')))
        );
    }
}

#[test]
fn edge_data_paths_empty() {
    let rig = Rig::fixture();
    let error = rig.real_path(Path::new("")).unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert!(error.details.is_empty());
    let root = Path::new("");
    relocate(&rig, root);
    let mut query = rig.query(vec![LeftoverKind::State]);
    query.data_dir = root.to_path_buf();
    let listing = list_retired_leftovers(&rig, &rig, None, &query).unwrap();
    let mut expected = state_item('a', "runtime", 33);
    expected.path = Some(root.join("plugin-state").join("runtime").join(id('a')));
    assert!(listing.leftovers.is_empty());
    assert_eq!(listing.totals.count, 0);
    assert_eq!(listing.totals.bytes, 0);
    let mut skipped = expected.clone();
    skipped.bytes = None;
    assert_eq!(
        listing.skipped,
        vec![SkippedLeftover {
            item: skipped,
            reason: CleanupSkipReason::OutsideDataDir
        }]
    );
    let mut request = rig.request(vec![LeftoverKind::State], false);
    request.data_dir = root.to_path_buf();
    let result = remove_retired_leftovers(&rig, &rig, None, &rig, &request).unwrap();
    assert!(result.removed.is_empty());
    assert_eq!(result.failed, 0);
    assert_eq!(result.skipped, listing.skipped);
    assert!(
        rig.0
            .lock()
            .unwrap()
            .directories
            .contains(&root.join("plugin-state").join("runtime").join(id('a')))
    );
}

#[test]
fn edge_resolved_worktree() {
    let rig = Rig::fixture();
    let path = Path::new("data/worktrees/a");
    assert_eq!(
        rig.real_path(Path::new(".")).unwrap(),
        PathBuf::from("/fixture/data")
    );
    assert_eq!(
        rig.real_path(path).unwrap(),
        PathBuf::from("/fixture/data")
            .join("data")
            .join("worktrees")
            .join("a")
    );
    assert_eq!(
        rig.real_path(Path::new("data/worktrees")).unwrap(),
        PathBuf::from("/fixture/data")
            .join("data")
            .join("worktrees")
    );
    {
        let mut m = rig.0.lock().unwrap();
        m.directories.insert(path.to_path_buf());
        m.records.get_mut("agents").unwrap()[0] = agent('a', "RETIRED", Some(path));
    }
    let listing =
        list_retired_leftovers(&rig, &rig, None, &rig.query(vec![LeftoverKind::Worktree])).unwrap();
    assert_eq!(
        rig.0.lock().unwrap().git_directories,
        vec![(
            PathBuf::from("/fixture/data"),
            PathBuf::from("/fixture/data")
                .join("data")
                .join("worktrees")
                .join("a")
        )]
    );
    let expected = LeftoverItem {
        kind: LeftoverKind::Worktree,
        agent_id: Some(id('a')),
        agent_name: Some("a".into()),
        project_id: Some("p".into()),
        agent_ids: vec![id('a')],
        runtime: None,
        path: Some(path.to_path_buf()),
        name: None,
        run_scoped: None,
        repo: Some("repo".into()),
        dirty: Some(false),
        bytes: None,
    };
    assert_eq!(listing.leftovers, vec![expected.clone()]);
    assert!(listing.skipped.is_empty());
    let result = rig.remove(vec![LeftoverKind::Worktree], false);
    assert_eq!(
        result.removed,
        vec![RemovedLeftover {
            item: expected,
            branch: None,
            kept: vec![],
        }]
    );
    assert!(result.skipped.is_empty());
    assert_eq!(result.failed, 0);
    {
        let m = rig.0.lock().unwrap();
        assert_eq!(
            m.git_directories.last().unwrap(),
            &(
                PathBuf::from("/fixture/data"),
                PathBuf::from("/fixture/data").join("repo")
            )
        );
    }
    assert!(!rig.0.lock().unwrap().directories.contains(path));
}

#[test]
fn edge_record_owner_capability_wait() {
    let rig = Rig::fixture();
    rig.state_folder('b', "runtime", 33);
    rig.state_folder('c', "runtime", 33);
    {
        let mut m = rig.0.lock().unwrap();
        m.records
            .get_mut("agents")
            .unwrap()
            .push(agent('b', "RETIRED", None));
        m.records
            .get_mut("agents")
            .unwrap()
            .push(agent('c', "RETIRED", None));
        for (owner, host) in [('a', "11111111"), ('c', "22222222"), ('d', "33333333")] {
            let name = format!("wefton-agent-{host}-00000000-00000000-00000000");
            m.files.insert(
                Path::new("data/sandbox-hosts/containers").join(format!("{name}.json")),
                format!(r#"{{"name":"{name}","hostHash":"{host}","agentId":"{}","projectId":"p","pid":42,"processStartedAt":"2026-01-01T00:00:00.000Z","recordedAt":"2026-01-01T00:00:00.000Z"}}"#, id(owner)).into_bytes(),
            );
            m.files.insert(Path::new("data/sandbox-hosts").join(format!("{host}.json")), format!(r#"{{"hostHash":"{host}","pid":42,"startedAt":"2026-01-01T00:00:00.000Z","heartbeatAt":"2026-01-01T00:00:00.000Z"}}"#).into_bytes());
        }
    }
    let listing =
        list_retired_leftovers(&rig, &rig, None, &rig.query(vec![LeftoverKind::State])).unwrap();
    assert!(
        listing
            .skipped
            .iter()
            .any(|s| s.item.agent_id.as_deref() == Some(id('a').as_str())
                && s.reason == CleanupSkipReason::UnknownContainerState)
    );
    assert!(
        listing
            .skipped
            .iter()
            .any(|s| s.item.agent_id.as_deref() == Some(id('c').as_str())
                && s.reason == CleanupSkipReason::UnknownContainerState)
    );
    assert!(
        listing.leftovers.iter().any(
            |item| item.agent_id.as_deref() == Some(id('b').as_str()) && item.bytes == Some(33)
        )
    );
    let result = rig.remove(vec![LeftoverKind::State], false);
    assert!(
        result
            .removed
            .iter()
            .any(|item| item.item.agent_id.as_deref() == Some(id('b').as_str()))
    );
    assert!(
        rig.0
            .lock()
            .unwrap()
            .directories
            .contains(&Rig::state_path('a', "runtime"))
    );
}

#[path = "cleanup_cases/common_ports.rs"]
mod common_ports;

#[path = "cleanup_cases/store_boundary.rs"]
mod store_boundary;

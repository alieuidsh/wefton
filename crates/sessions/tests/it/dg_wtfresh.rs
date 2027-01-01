use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::time::{Duration, Instant};

use wefton_contracts::child_env::ChildEnvironment;
use wefton_contracts::proto_vocab::ContextPolicy;
use wefton_execution_ports::process::{GitRunOutput, GitRunPort};
use wefton_feature_ports::projects as pr;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_sessions::session_command::fresh_worktree::{
    FreshResetInputs, FreshResetOutcome, FreshResetRequest, reset_agent_worktree_for_fresh,
};
use wefton_state_ports::audit::sanitized_audit_event_value;
use wefton_state_ports::store::{StorePort, StoredRecord};
use wefton_testkit::{git::run as git, store::FakeStore};

type R<T> = Result<T, WeftonError>;

fn unsupported(op: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: format!("unused fixture operation {op}"),
        details: BTreeMap::new(),
    }
}

fn io_error(op: &str, detail: String) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: format!("{op}: {detail}"),
        details: BTreeMap::new(),
    }
}

macro_rules! stubs {
    ($(fn $name:ident($($arg:ident: $ty:ty),* $(,)?) -> $ret:ty;)*) => { $(fn $name(&self, $($arg:$ty),*) -> $ret { let _ = ($($arg,)*); Err(unsupported(stringify!($name))) })* };
}

const AGENT: &str = "agent_1";

struct Fixture {
    _root: Arc<wefton_testkit::TempDir>,
    repo: PathBuf,
    tree: PathBuf,
    agent: String,
    store: FakeStore,
    project: Option<PathBuf>,
    main_ref: Option<String>,
    locks: Option<Arc<Mutex<HashSet<PathBuf>>>>,
    verified: Option<wefton_foundation::git_repo::VerifiedGitFolder>,
}

#[rustfmt::skip]
impl pr::ProjectService for Fixture {
    stubs! {

        fn worktrees(project_id: &str) -> R<Vec<pr::WorktreeRecord>>;
        fn select_environment(project_id: &str) -> R<pr::EnvironmentSelection>;
        fn set_sandbox(request: &pr::SandboxSetRequest, mutate: Option<&mut pr::SandboxMutation>) -> R<pr::ProjectSandbox>;
        fn active_worktree_count(project_id: &str) -> R<usize>;
        fn open_project(name: &str, repo: Option<&str>, policy: Option<JsonValue>, actor: &str) -> R<pr::ProjectRecord>;
        fn effective_project_limits(project_id: &str) -> R<JsonValue>;
    }
    fn get_project(&self, id: &str) -> R<pr::ProjectRecord> {
        assert_eq!(id,"p1");
        Ok(self.projects()?.pop().unwrap())
    }
    fn projects(&self) -> R<Vec<pr::ProjectRecord>> {
        Ok(vec![pr::ProjectRecord {
            id: "p1".into(),
            name: "fixture".to_owned(),
            repo: self.project.as_ref().map(|p| p.to_str().unwrap().to_owned()),
            policy: JsonValue::Null,
            created_at: std::time::SystemTime::UNIX_EPOCH,
        }])
    }
    fn lock_worker_worktree(&self, path: &str) -> R<Option<Box<dyn wefton_state_ports::store::AdvisoryLock>>> {
        if let Some(locks) = &self.locks {
            if !locks.lock().unwrap().insert(PathBuf::from(path)) { return Err(lock_busy()); }
            return Ok(Some(Box::new(AllocationLock { locks: locks.clone(), path: path.into() })));
        }
        self.store.acquire_file_lock(&wefton_foundation::core_path_key::worker_copy_lock(path), &wefton_state_ports::store::default_lock_options()).map(Some)
    }
    fn project_main_ref(&self, _project_id: &str) -> R<Option<String>> {
        Ok(self.main_ref.clone())
    }
    fn verified_git_folder(
        &self,
        _project_id: &str,
    ) -> Option<wefton_foundation::git_repo::VerifiedGitFolder> {
        self.verified.clone()
    }
}

struct RealGit;
impl GitRunPort for RealGit {
    fn run_git(
        &self,
        cwd: &Path,
        args: &[String],
        _env: &ChildEnvironment,
        _input: Option<&[u8]>,
        _repo: &wefton_foundation::git_repo::GitRepo,
    ) -> R<GitRunOutput> {
        let output = wefton_testkit::git::command()
            .args(args)
            .current_dir(cwd)
            .output()
            .map_err(|err| io_error("spawn git", err.to_string()))?;
        Ok(GitRunOutput {
            exit_code: output.status.code().unwrap_or(128),
            stdout: output.stdout,
            stderr: output.stderr,
        })
    }
}

fn string(s: &str) -> JsonValue {
    JsonValue::String(s.into())
}

fn setup(branch: &str) -> Fixture {
    let root = Arc::new(wefton_testkit::TempDir::new("wefton dg_wtfresh 測試"));
    let repo = root.join("repo");
    let tree = root.join("agent work 樹");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-b", "main"]);
    fs::write(repo.join("initial.txt"), "initial\n").unwrap();
    fs::write(repo.join(".gitignore"), "*.cache\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-m", "initial"]);
    linked_fixture(root, repo, tree, branch, AGENT)
}

fn linked_fixture(
    root: Arc<wefton_testkit::TempDir>,
    repo: PathBuf,
    tree: PathBuf,
    branch: &str,
    agent: &str,
) -> Fixture {
    git(
        &repo,
        &["worktree", "add", "-b", branch, tree.to_str().unwrap()],
    );
    let store = FakeStore::new();
    store.seed(
        "agents",
        StoredRecord {
            id: agent.into(),
            version: 7,
            fields: [
                ("projectId".into(), string("p1")),
                ("role".into(), string("worker")),
                ("branch".into(), string(branch)),
                ("worktree".into(), string(tree.to_str().unwrap())),
                ("worktreePath".into(), string(tree.to_str().unwrap())),
                ("unrelated".into(), string("stay")),
            ]
            .into(),
        },
    );
    Fixture {
        _root: root,
        project: Some(repo.clone()),
        repo,
        tree,
        agent: agent.into(),
        store,
        main_ref: None,
        locks: None,
        verified: None,
    }
}

impl Fixture {
    fn row(&self) -> StoredRecord {
        self.store.get("agents", &self.agent).unwrap().unwrap()
    }

    fn current(&self) -> PathBuf {
        let JsonValue::String(value) = &self.row().fields["worktree"] else {
            panic!()
        };
        PathBuf::from(value)
    }

    fn run(
        &self,
        git: &dyn GitRunPort,
        fence: &dyn Fn() -> R<()>,
        fresh: bool,
        context: Option<ContextPolicy>,
    ) -> R<FreshResetOutcome> {
        let fs =
            wefton_host_state::fs_boundary::host_filesystem_adapter(self.repo.parent().unwrap())
                .unwrap();
        reset_agent_worktree_for_fresh(
            &FreshResetInputs {
                projects: self,
                git,
                env: &ChildEnvironment::new(),
                filesystem: &fs,
                clock: &wefton_process::clock::NativeClock,
                project_store: &self.store,
                held: &wefton_foundation::redact::held_value_registry(),
                fence,
                reopen_command: None,
            },
            &FreshResetRequest {
                agent_id: &self.agent,
                project_id: "p1",
                actor: "human:tester",
                session_id: "s1",
                fresh,
                context,
            },
        )
    }

    fn reset(&self) -> FreshResetOutcome {
        self.run(&RealGit, &|| Ok(()), true, None)
            .expect("fresh turn")
    }

    fn dirt(&self) -> Vec<Vec<u8>> {
        let admin = git(&self.tree, &["rev-parse", "--absolute-git-dir"]);
        let path = self.tree.join("initial.txt");
        fs::write(&path, b"staged\x00version").unwrap();
        git(&self.tree, &["add", "initial.txt"]);
        fs::write(&path, b"dirty\x00version").unwrap();
        fs::write(self.tree.join("scratch.cache"), b"ignored").unwrap();
        fs::write(self.tree.join("outside"), b"untracked").unwrap();
        snapshot(&self.tree, Path::new(&admin))
    }

    fn assert_new(&self, before: &Path) {
        let new = self.current();
        assert_ne!(new, before);
        assert_eq!(new.parent(), before.parent());
        let row = self.row();
        let head = git(&new, &["rev-parse", "HEAD"]);
        let branch = git(&new, &["symbolic-ref", "--short", "HEAD"]);
        assert_eq!(row.fields["base"], string(&head));
        assert_eq!(row.fields["branch"], string(&branch));
        assert!(!row.fields.contains_key("worktreePath"));
        assert_eq!(row.fields["unrelated"], string("stay"));
        assert!(branch.starts_with("wefton/fresh/"));
        assert_eq!(git(&new, &["status", "--porcelain", "--ignored"]), "");
        assert_eq!(
            head,
            git(
                &self.repo,
                &["rev-parse", self.main_ref.as_deref().unwrap_or("main")]
            )
        );
    }
}

fn snapshot(tree: &Path, admin: &Path) -> Vec<Vec<u8>> {
    [
        tree.join("initial.txt"),
        tree.join("scratch.cache"),
        tree.join("outside"),
        tree.join(".git"),
        admin.join("index"),
        admin.join("gitdir"),
        admin.join("HEAD"),
    ]
    .into_iter()
    .map(|p| fs::read(p).unwrap())
    .collect()
}

#[test]
fn fresh_preserves_index_dirty_ignored_untracked_and_unmerged_work_in_place() {
    let f = setup("feature/unsent");
    fs::write(f.tree.join("feature.txt"), "committed").unwrap();
    git(&f.tree, &["add", "feature.txt"]);
    git(&f.tree, &["commit", "-m", "unmerged"]);
    let admin = git(&f.tree, &["rev-parse", "--absolute-git-dir"]);
    let before = f.dirt();
    let result = f
        .run(&RealGit, &|| Ok(()), false, Some(ContextPolicy::Fresh))
        .unwrap();
    f.assert_new(&f.tree);
    assert_eq!(f.row().version, 8);
    assert_eq!(f.store.writes(), 1);
    assert_eq!(result.old_branch.as_deref(), Some("feature/unsent"));
    assert_eq!(result.moved_to.as_deref(), f.tree.to_str());
    assert_eq!(snapshot(&f.tree, Path::new(&admin)), before);
    assert_eq!(fs::read(f.tree.join("feature.txt")).unwrap(), b"committed");
    assert!(!f.current().join("feature.txt").exists());
    assert_eq!(f.store.obligations().len(), 1);
    let event = f.store.obligations().remove(0).event;
    let JsonValue::Object(audit) = sanitized_audit_event_value(&event) else {
        panic!()
    };
    assert_eq!(audit["action"], string("worktree.reset"));
    let JsonValue::Object(data) = &audit["data"] else {
        panic!()
    };
    assert_eq!(data["movedTo"], string(f.tree.to_str().unwrap()));
    assert_eq!(
        data["showCommand"],
        string(result.show_command.as_deref().unwrap())
    );
    assert!(
        matches!(&data["returnCommand"],JsonValue::String(cmd) if cmd.starts_with("cd -- ") && cmd.contains("agent work 樹"))
    );
}

#[test]
fn fresh_locked_and_detached_work_stays_registered_even_on_repeated_reset() {
    let f = setup(&"a".repeat(185));
    git(&f.tree, &["checkout", "--detach"]);
    git(
        &f.repo,
        &[
            "worktree",
            "lock",
            "--reason",
            "mine",
            f.tree.to_str().unwrap(),
        ],
    );
    assert!(f.reset().old_branch.unwrap().starts_with("detached@"));
    let first = f.current();
    fs::write(first.join("only.cache"), b"ignored only").unwrap();
    f.reset();
    f.assert_new(&first);
    assert_eq!(fs::read(first.join("only.cache")).unwrap(), b"ignored only");
    let list = git(&f.repo, &["worktree", "list", "--porcelain", "-z"]);
    assert!(list.contains("locked mine"));
    for path in [&f.tree, &first, &f.current()] {
        assert!(list.contains(path.to_str().unwrap()));
    }
}

#[test]
fn fresh_preserves_ignored_paths_even_when_main_tracks_the_same_names() {
    let f = setup("conflict");
    fs::create_dir(f.tree.join("dir.cache")).unwrap();
    fs::write(f.tree.join("dir.cache/work"), "ignored child").unwrap();
    fs::write(f.tree.join("file.cache"), "ignored").unwrap();
    fs::write(f.repo.join("dir.cache"), "main file").unwrap();
    fs::create_dir(f.repo.join("file.cache")).unwrap();
    fs::write(f.repo.join("file.cache/work"), "main child").unwrap();
    git(&f.repo, &["add", "-f", "dir.cache", "file.cache"]);
    git(&f.repo, &["commit", "-m", "overlap"]);
    f.reset();
    f.assert_new(&f.tree);
    assert_eq!(
        fs::read(f.tree.join("dir.cache/work")).unwrap(),
        b"ignored child"
    );
    assert_eq!(fs::read(f.tree.join("file.cache")).unwrap(), b"ignored");
}

#[test]
fn compact_turn_never_touches_the_worktree() {
    let mut f = setup("compact");
    assert!(
        !f.run(&RealGit, &|| Ok(()), false, Some(ContextPolicy::Compact))
            .unwrap()
            .reset
    );
    f.project = None;
    assert!(!f.reset().reset);
    assert_eq!(f.store.writes(), 0);
}

#[test]
fn fresh_rejects_foreign_missing_and_project_trees() {
    let f = setup("own");
    let other = setup("other");
    let missing = f.tree.with_file_name("gone");
    for path in [&other.tree, &f.repo, &missing] {
        let mut row = f.row();
        row.fields
            .insert("worktree".into(), string(path.to_str().unwrap()));
        row.fields.remove("worktreePath");
        f.store.seed("agents", row);
        assert_eq!(
            f.run(&RealGit, &|| Ok(()), true, None).unwrap_err().code,
            ErrorCode::IntegrityFailure
        );
    }
    assert_eq!(f.store.writes(), 0);
}

#[test]
fn fresh_reset_with_a_linked_worktree_project_record() {
    let mut f = setup("feature");
    let project = f.repo.with_file_name("project linked 專案");
    git(
        &f.repo,
        &["worktree", "add", "-b", "linked", project.to_str().unwrap()],
    );
    f.project = Some(project);
    let common = f.repo.join(".git").canonicalize().unwrap();
    let (dev, ino) = wefton_foundation::git_repo::VerifiedGitFolder::file_id(&common).unwrap();
    f.verified = Some(wefton_foundation::git_repo::VerifiedGitFolder::new(
        common, dev, ino,
    ));
    let before = f.dirt();
    f.run(
        &wefton_process::worktree_git::GitRunAdapter,
        &|| Ok(()),
        true,
        None,
    )
    .expect("confined reset");
    f.assert_new(&f.tree);
    let admin = git(&f.tree, &["rev-parse", "--absolute-git-dir"]);
    assert_eq!(snapshot(&f.tree, Path::new(&admin)), before);
}

#[test]
fn fresh_reset_uses_configured_non_main_branch() {
    let mut f = setup("seat");
    git(&f.repo, &["branch", "-m", "main", "release/2.x"]);
    git(&f.repo, &["commit", "--allow-empty", "-m", "new"]);
    f.main_ref = Some("refs/heads/missing".into());
    let err = f.run(&RealGit, &|| Ok(()), true, None).unwrap_err();
    assert_eq!(err.details["reason"], string("main_branch_missing"));
    assert_eq!(f.current(), f.tree);
    f.main_ref = Some("refs/heads/release/2.x".into());
    f.reset();
    f.assert_new(&f.tree);
}

#[derive(Clone, Copy, Debug)]
enum Stop {
    BeforeAdd,
    Folder,
    Pointer,
    Initializing,
    Added,
    WrongBranch,
    Dirty,
    Store,
    Recorded,
}

struct Fault(Stop);

impl GitRunPort for Fault {
    fn run_git(
        &self,
        cwd: &Path,
        args: &[String],
        env: &ChildEnvironment,
        input: Option<&[u8]>,
        repo: &wefton_foundation::git_repo::GitRepo,
    ) -> R<GitRunOutput> {
        assert!(!matches!(
            args.get(1).map(String::as_str),
            Some("move" | "repair" | "remove")
        ));
        if args[0] != "worktree" || args[1] != "add" {
            return RealGit.run_git(cwd, args, env, input, repo);
        }
        let path = Path::new(&args[5]);
        assert!(path.is_dir());
        match self.0 {
            Stop::Folder => (),
            Stop::Pointer => {
                let mut args = args.to_vec();
                args.insert(2, "--no-checkout".into());
                let out = RealGit.run_git(cwd, &args, env, input, repo)?;
                assert_eq!(out.exit_code, 0);
                assert!(path.join(".git").is_file());
            }
            Stop::Initializing => kill_our_add(cwd, path, args),
            Stop::Added | Stop::WrongBranch | Stop::Dirty => {
                let out = RealGit.run_git(cwd, args, env, input, repo)?;
                assert_eq!(out.exit_code, 0);
                match self.0 {
                    Stop::WrongBranch => {
                        git(path, &["checkout", "--detach"]);
                        return Ok(out);
                    }
                    Stop::Dirty => {
                        fs::write(path.join("late"), "keep").unwrap();
                        return Ok(out);
                    }
                    _ => (),
                }
            }
            _ => return RealGit.run_git(cwd, args, env, input, repo),
        }
        Err(io_error("injected stop", format!("{:?}", self.0)))
    }
}

fn kill_our_add(repo: &Path, path: &Path, args: &[String]) {
    use std::time::{Duration, Instant};
    let mut child = wefton_testkit::git::command()
        .current_dir(repo)
        .args(args)
        .spawn()
        .unwrap();
    let pid = child.id();
    assert!(pid > 1);
    let locked = repo
        .join(".git/worktrees")
        .join(path.file_name().unwrap())
        .join("locked");
    let until = Instant::now() + Duration::from_secs(10);
    let pointer = path.join(".git");
    let mut observed = false;
    while Instant::now() < until && child.try_wait().unwrap().is_none() {
        if pointer.is_file()
            && fs::read_to_string(&locked).is_ok_and(|v| v.trim() == "initializing")
        {
            observed = true;
            break;
        }
        std::thread::yield_now();
    }
    if child.try_wait().unwrap().is_none() {
        assert_eq!(child.id(), pid);
        assert!(pid > 1);
        child.kill().unwrap();
    }
    let until = Instant::now() + Duration::from_secs(10);
    while child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(observed);
    assert_eq!(fs::read_to_string(locked).unwrap().trim(), "initializing");
}

#[test]
fn fresh_stops_at_every_publication_boundary_retry_uses_another_name() {
    for stop in [
        Stop::BeforeAdd,
        Stop::Folder,
        Stop::Pointer,
        Stop::Initializing,
        Stop::Added,
        Stop::WrongBranch,
        Stop::Dirty,
        Stop::Store,
        Stop::Recorded,
    ] {
        let f = setup("seat");
        let before = f.dirt();
        let admin = git(&f.tree, &["rev-parse", "--absolute-git-dir"]);
        if matches!(stop, Stop::Initializing) {
            fs::write(f.repo.join("large"), vec![42; 8 * 1024 * 1024]).unwrap();
            git(&f.repo, &["add", "large"]);
            git(&f.repo, &["commit", "-m", "keep add observable"]);
        }
        if matches!(stop, Stop::Store) {
            f.store.reset_writes(Some(1));
        }
        let result = f.run(
            &Fault(stop),
            &|| {
                if matches!(stop, Stop::BeforeAdd) {
                    Err(unsupported("lost fence"))
                } else {
                    Ok(())
                }
            },
            true,
            None,
        );
        if matches!(stop, Stop::Recorded) {
            result.unwrap();
            f.assert_new(&f.tree);
            assert_eq!(f.store.obligations().len(), 1);
        } else {
            assert!(result.is_err(), "{stop:?}");
            assert_eq!(f.row().version, 7);
            assert_eq!(f.current(), f.tree);
            assert!(f.store.obligations().is_empty());
        }
        let siblings: Vec<_> = fs::read_dir(f.tree.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        let old = f.current();
        f.reset();
        f.assert_new(&old);
        assert!(!siblings.contains(&f.current()));
        assert_eq!(snapshot(&f.tree, Path::new(&admin)), before);
    }
}

#[test]
fn fresh_lost_fence_after_add_keeps_late_writes_and_refuses_publication() {
    let f = setup("seat");
    let calls = AtomicUsize::new(0);
    let fence = || {
        if calls.fetch_add(1, Ordering::SeqCst) == 3 {
            fs::write(f.tree.join("late"), "still here").unwrap();
            return Err(unsupported("fence lost"));
        }
        Ok(())
    };
    assert!(f.run(&RealGit, &fence, true, None).is_err());
    assert_eq!(calls.load(Ordering::SeqCst), 4);
    assert_eq!(f.store.writes(), 0);
    f.reset();
    assert_eq!(fs::read(f.tree.join("late")).unwrap(), b"still here");
}

#[test]
fn fresh_concurrent_publications_only_one_version_wins() {
    let f = setup("seat");
    let ready = AtomicUsize::new(0);
    let one = || {
        let calls = AtomicUsize::new(0);
        f.run(
            &RealGit,
            &|| {
                if calls.fetch_add(1, Ordering::SeqCst) == 1 {
                    ready.fetch_add(1, Ordering::SeqCst);
                    let start = std::time::Instant::now();
                    while ready.load(Ordering::SeqCst) != 2 {
                        assert!(start.elapsed() < std::time::Duration::from_secs(10));
                        std::thread::sleep(std::time::Duration::from_millis(1));
                    }
                }
                Ok(())
            },
            true,
            None,
        )
    };
    std::thread::scope(|scope| {
        let a = scope.spawn(one);
        let b = one();
        let a = a.join().unwrap();
        assert_ne!(a.is_ok(), b.is_ok());
        assert_eq!(
            a.err().or_else(|| b.err()).unwrap().code,
            ErrorCode::Conflict
        );
    });
    assert_eq!(f.row().version, 8);
    assert_eq!(f.store.obligations().len(), 1);
    f.assert_new(&f.tree);
}

#[test]
fn fresh_closes_legacy_plan_with_switch_without_repairing_the_moved_folder() {
    for stage in 0..if cfg!(unix) { 4 } else { 3 } {
        let f = setup("seat");
        let admin = git(&f.tree, &["rev-parse", "--absolute-git-dir"]);
        let before = f.dirt();
        let moved = f
            .tree
            .with_file_name("agent work 樹.fresh-moved.20261230-071530.seat");
        f.store.seed(
            "fresh-moves",
            StoredRecord {
                id: AGENT.into(),
                version: 1,
                fields: [
                    ("oldPath".into(), string(f.tree.to_str().unwrap())),
                    ("newPath".into(), string(moved.to_str().unwrap())),
                    ("gitDir".into(), string(&admin)),
                    ("task".into(), string("seat")),
                ]
                .into(),
            },
        );
        #[cfg(unix)]
        if stage == 3 {
            let alias = f.tree.with_file_name("seat alias");
            std::os::unix::fs::symlink(&f.tree, &alias).unwrap();
            let mut row = f.row();
            row.fields
                .insert("worktree".into(), string(alias.to_str().unwrap()));
            f.store.seed("agents", row);
        }
        if stage > 0 {
            fs::rename(&f.tree, &moved).unwrap();
        }
        if stage == 2 {
            fs::create_dir(&f.tree).unwrap();
            fs::write(f.tree.join("foreign"), "stay").unwrap();
        }
        f.store.reset_writes(Some(1));
        assert!(f.run(&RealGit, &|| Ok(()), true, None).is_err());
        assert!(f.store.get("fresh-moves", AGENT).unwrap().is_some());
        let outcome = f.reset();
        let kept = if stage > 0 { &moved } else { &f.tree };
        assert_eq!(outcome.moved_to.as_deref(), kept.to_str());
        assert_eq!(snapshot(kept, Path::new(&admin)), before);
        assert!(f.store.get("fresh-moves", AGENT).unwrap().is_none());
        if stage == 2 {
            assert_eq!(fs::read(f.tree.join("foreign")).unwrap(), b"stay");
        }
        f.assert_new(&f.tree);
    }
}

struct Git243;
impl GitRunPort for Git243 {
    fn run_git(
        &self,
        cwd: &Path,
        args: &[String],
        env: &ChildEnvironment,
        input: Option<&[u8]>,
        repo: &wefton_foundation::git_repo::GitRepo,
    ) -> R<GitRunOutput> {
        if args.first().is_some_and(|arg| arg == "worktree") {
            let common = git(cwd, &["rev-parse", "--git-common-dir"]);
            let common = cwd.join(common);
            if let Ok(entries) = fs::read_dir(common.join("worktrees")) {
                for entry in entries.flatten() {
                    let commondir = entry.path().join("commondir");
                    if fs::read(&commondir).is_ok_and(|bytes| bytes.is_empty()) {
                        return Ok(GitRunOutput {
                            exit_code: 128,
                            stdout: Vec::new(),
                            stderr: format!(
                                "fatal: failed to read {}/commondir: Success",
                                entry.path().display()
                            )
                            .into_bytes(),
                        });
                    }
                }
            }
        }
        RealGit.run_git(cwd, args, env, input, repo)
    }
}

struct TracedGit<'a> {
    inner: &'a dyn GitRunPort,
    common_queries: AtomicUsize,
    worktree_commands: AtomicUsize,
}

impl<'a> TracedGit<'a> {
    fn new(inner: &'a dyn GitRunPort) -> Self {
        Self {
            inner,
            common_queries: AtomicUsize::new(0),
            worktree_commands: AtomicUsize::new(0),
        }
    }
}

impl GitRunPort for TracedGit<'_> {
    fn run_git(
        &self,
        cwd: &Path,
        args: &[String],
        env: &ChildEnvironment,
        input: Option<&[u8]>,
        repo: &wefton_foundation::git_repo::GitRepo,
    ) -> R<GitRunOutput> {
        if args == ["rev-parse", "--path-format=absolute", "--git-common-dir"] {
            self.common_queries.fetch_add(1, Ordering::SeqCst);
        }
        if args.first().is_some_and(|arg| arg == "worktree") {
            self.worktree_commands.fetch_add(1, Ordering::SeqCst);
        }
        self.inner.run_git(cwd, args, env, input, repo)
    }
}

// Model Git versions that skip the personal registration, independently of
// which Git the test machine has. Only Git is given a view without it;
// recovery would still see the original folder if called before or after Git.
struct GitSkippingPersonal(PathBuf);

impl GitRunPort for GitSkippingPersonal {
    fn run_git(
        &self,
        cwd: &Path,
        args: &[String],
        env: &ChildEnvironment,
        input: Option<&[u8]>,
        repo: &wefton_foundation::git_repo::GitRepo,
    ) -> R<GitRunOutput> {
        if !args.first().is_some_and(|arg| arg == "worktree") {
            return RealGit.run_git(cwd, args, env, input, repo);
        }
        let hidden = self
            .0
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("test-personal-hidden");
        fs::rename(&self.0, &hidden).unwrap();
        let output = RealGit.run_git(cwd, args, env, input, repo);
        fs::rename(&hidden, &self.0).unwrap();
        output
    }
}

#[test]
fn fresh_leaves_personal_half_registration_when_git_passes_over_it() {
    let fixture = setup("agent");
    let admin = fixture.repo.join(".git/worktrees/personal");
    fs::create_dir(&admin).unwrap();
    fs::write(admin.join("locked"), "initializing").unwrap();
    fs::write(admin.join("commondir"), "").unwrap();
    let permissive = GitSkippingPersonal(admin.clone());
    let git = TracedGit::new(&permissive);
    fixture.run(&git, &|| Ok(()), true, None).unwrap();
    fixture.assert_new(&fixture.tree);
    assert_eq!(
        git.common_queries.load(Ordering::SeqCst),
        0,
        "successful Git needs no recovery"
    );
    assert_eq!(fs::read(admin.join("commondir")).unwrap(), b"");
    assert_eq!(fs::read(admin.join("locked")).unwrap(), b"initializing");
    assert_eq!(fs::read_dir(&admin).unwrap().count(), 2);
    assert!(!fixture.repo.join(".git/wefton-kept").exists());
}

#[test]
fn fresh_recovers_empty_commondir_with_git_243() {
    // A killed Git 2.43 leaves the zero HEAD; newer versions leave none.
    for head in [None, Some("0".repeat(40)), Some("0".repeat(64))] {
        recovers_empty_commondir(head);
    }
}

fn recovers_empty_commondir(head: Option<String>) {
    let fixture = setup("agent");
    let base = git(&fixture.repo, &["rev-parse", "main"]);
    let leaf = wefton_foundation::core_path_key::fresh_worktree_leaf(
        AGENT,
        &base,
        "fresh_123456789abcdef0123456789abcdef0",
    );
    let worktree = fixture.tree.parent().unwrap().join(&leaf);
    let admin = fixture.repo.join(".git/worktrees").join(&leaf);
    fs::create_dir(&admin).unwrap();
    fs::create_dir(&worktree).unwrap();
    fs::write(admin.join("locked"), "initializing").unwrap();
    fs::write(
        admin.join("gitdir"),
        format!("{}\n", worktree.join(".git").display()),
    )
    .unwrap();
    if let Some(id) = head {
        fs::write(admin.join("HEAD"), format!("{id}\n")).unwrap();
    }
    fs::write(admin.join("commondir"), "").unwrap();
    fs::write(
        worktree.join(".git"),
        format!("gitdir: {}\n", admin.display()),
    )
    .unwrap();
    fixture
        .run(&Git243, &|| Ok(()), true, None)
        .expect("recover and create a new worktree");
    fixture.assert_new(&fixture.tree);
    assert!(!admin.exists());
    assert!(
        fs::read_dir(fixture.repo.join(".git"))
            .unwrap()
            .flatten()
            .any(|entry| {
                entry.path().is_dir() && entry.path().join(&leaf).join("commondir").is_file()
            })
    );
}

#[test]
fn fresh_leaves_half_registration_with_a_written_head() {
    let fixture = setup("agent");
    let base = git(&fixture.repo, &["rev-parse", "main"]);
    let leaf = wefton_foundation::core_path_key::fresh_worktree_leaf(
        AGENT,
        &base,
        "fresh_123456789abcdef0123456789abcdef0",
    );
    let worktree = fixture.tree.parent().unwrap().join(&leaf);
    let admin = fixture.repo.join(".git/worktrees").join(&leaf);
    fs::create_dir(&admin).unwrap();
    fs::create_dir(&worktree).unwrap();
    fs::write(admin.join("locked"), "initializing").unwrap();
    fs::write(
        admin.join("gitdir"),
        format!("{}\n", worktree.join(".git").display()),
    )
    .unwrap();
    fs::write(admin.join("HEAD"), format!("{base}\n")).unwrap();
    fs::write(admin.join("commondir"), "").unwrap();
    let error = fixture.run(&Git243, &|| Ok(()), true, None).unwrap_err();
    assert!(error.message.contains(&leaf), "{}", error.message);
    assert_eq!(fs::read_to_string(admin.join("HEAD")).unwrap().trim(), base);
    assert!(!fixture.repo.join(".git/wefton-kept").exists());
}

#[test]
fn fresh_leaves_personal_half_registration_and_names_it() {
    let fixture = setup("agent");
    let admin = fixture.repo.join(".git/worktrees/personal");
    fs::create_dir(&admin).unwrap();
    fs::write(admin.join("locked"), "initializing").unwrap();
    fs::write(admin.join("commondir"), "").unwrap();
    let git = TracedGit::new(&Git243);
    let error = fixture.run(&git, &|| Ok(()), true, None).unwrap_err();
    assert_eq!(git.common_queries.load(Ordering::SeqCst), 1);
    assert_eq!(
        git.worktree_commands.load(Ordering::SeqCst),
        2,
        "retry Git exactly once"
    );
    assert!(error.message.contains("personal"), "{}", error.message);
    assert!(
        error.message.contains("when no wefton runs"),
        "{}",
        error.message
    );
    assert!(admin.is_dir());
    assert_eq!(fs::read(admin.join("commondir")).unwrap(), b"");
    assert_eq!(fs::read(admin.join("locked")).unwrap(), b"initializing");
    assert_eq!(fs::read_dir(&admin).unwrap().count(), 2);
    assert!(!fixture.repo.join(".git/wefton-kept").exists());
}

#[test]
fn fresh_leaves_half_registration_with_missing_or_foreign_gitdir() {
    for foreign in [false, true] {
        let fixture = setup("agent");
        let base = git(&fixture.repo, &["rev-parse", "main"]);
        let leaf = wefton_foundation::core_path_key::fresh_worktree_leaf(
            AGENT,
            &base,
            "fresh_123456789abcdef0123456789abcdef0",
        );
        let admin = fixture.repo.join(".git/worktrees").join(&leaf);
        fs::create_dir(&admin).unwrap();
        fs::write(admin.join("locked"), "initializing").unwrap();
        fs::write(admin.join("commondir"), "").unwrap();
        if foreign {
            fs::write(
                admin.join("gitdir"),
                fixture.tree.join(".git").to_string_lossy().as_bytes(),
            )
            .unwrap();
        }
        let error = fixture.run(&Git243, &|| Ok(()), true, None).unwrap_err();
        assert!(error.message.contains(&leaf), "{}", error.message);
        assert!(admin.is_dir());
    }
}

#[test]
fn fresh_leaves_half_registration_when_allocation_lock_is_held() {
    let mut fixture = setup("agent");
    let base = git(&fixture.repo, &["rev-parse", "main"]);
    let locks = Arc::new(Mutex::new(HashSet::new()));
    let mut admins = Vec::new();
    for i in 0..8 {
        let leaf = wefton_foundation::core_path_key::fresh_worktree_leaf(
            AGENT,
            &base,
            &format!("fresh_{i:032x}"),
        );
        let work = fixture.tree.parent().unwrap().join(&leaf);
        let admin = fixture.repo.join(".git/worktrees").join(&leaf);
        fs::create_dir(&admin).unwrap();
        fs::create_dir(&work).unwrap();
        fs::write(admin.join("locked"), "initializing").unwrap();
        fs::write(admin.join("commondir"), "").unwrap();
        fs::write(
            admin.join("gitdir"),
            format!("{}\n", work.join(".git").display()),
        )
        .unwrap();
        locks.lock().unwrap().insert(work);
        admins.push(admin);
    }
    fixture.locks = Some(locks.clone());
    let git = TracedGit::new(&Git243);
    let started = Instant::now();
    let error = fixture.run(&git, &|| Ok(()), true, None).unwrap_err();
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_secs(5),
        "wait for the held allocator: {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(7),
        "eight locks share one five-second budget: {elapsed:?}"
    );
    assert_eq!(git.common_queries.load(Ordering::SeqCst), 1);
    assert_eq!(git.worktree_commands.load(Ordering::SeqCst), 2);
    assert!(
        error.message.contains("when no wefton runs"),
        "{}",
        error.message
    );
    assert!(
        admins
            .iter()
            .any(|admin| error.message.contains(admin.to_str().unwrap())),
        "{}",
        error.message
    );
    for admin in admins {
        assert!(admin.is_dir());
        assert_eq!(fs::read(admin.join("commondir")).unwrap(), b"");
        assert_eq!(fs::read(admin.join("locked")).unwrap(), b"initializing");
    }
    assert_eq!(locks.lock().unwrap().len(), 8);
    assert!(!fixture.repo.join(".git/wefton-kept").exists());
}

fn lock_busy() -> WeftonError {
    WeftonError {
        code: ErrorCode::Conflict,
        message: "allocation lock held".into(),
        details: [("reason".into(), string("lock_timeout"))].into(),
    }
}

struct AllocationLock {
    locks: Arc<Mutex<HashSet<PathBuf>>>,
    path: PathBuf,
}

impl Drop for AllocationLock {
    fn drop(&mut self) {
        assert!(self.locks.lock().unwrap().remove(&self.path));
    }
}

impl wefton_state_ports::store::AdvisoryLock for AllocationLock {
    fn touch(&self) -> R<()> {
        Ok(())
    }

    fn release(self: Box<Self>) -> R<()> {
        Ok(())
    }
}

// Model an allocator still holding its lock while commondir is empty.
// Every other seat must see that state before the first add finishes.
#[derive(Default)]
struct SlowGit243 {
    lists: AtomicUsize,
    slowed: AtomicBool,
    empty: AtomicBool,
    failures: AtomicUsize,
}

impl GitRunPort for SlowGit243 {
    fn run_git(
        &self,
        cwd: &Path,
        args: &[String],
        env: &ChildEnvironment,
        input: Option<&[u8]>,
        repo: &wefton_foundation::git_repo::GitRepo,
    ) -> R<GitRunOutput> {
        let worktree = args.first().is_some_and(|arg| arg == "worktree");
        if worktree
            && args.get(1).is_some_and(|arg| arg == "list")
            && self.lists.fetch_add(1, Ordering::SeqCst) > 0
        {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !self.empty.load(Ordering::SeqCst) {
                assert!(
                    Instant::now() < deadline,
                    "first allocator never reached commondir"
                );
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        let out = Git243.run_git(cwd, args, env, input, repo)?;
        if worktree && out.exit_code != 0 {
            self.failures.fetch_add(1, Ordering::SeqCst);
        }
        if worktree
            && args.get(1).is_some_and(|arg| arg == "add")
            && out.exit_code == 0
            && !self.slowed.swap(true, Ordering::SeqCst)
        {
            let target = Path::new(&args[args.iter().position(|arg| arg == "--").unwrap() + 1]);
            let admin = PathBuf::from(git(target, &["rev-parse", "--absolute-git-dir"]));
            let common = fs::read(admin.join("commondir")).unwrap();
            fs::write(admin.join("commondir"), "").unwrap();
            self.empty.store(true, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(200));
            fs::write(admin.join("commondir"), common).unwrap();
        }
        Ok(out)
    }
}

#[test]
fn fresh_eight_seats_wait_for_live_empty_commondir() {
    let first = setup("seat_0");
    let mut fixtures = Vec::new();
    for i in 1..8 {
        fixtures.push(linked_fixture(
            first._root.clone(),
            first.repo.clone(),
            first.tree.parent().unwrap().join(format!("seat_{i}")),
            &format!("seat_{i}"),
            &format!("agent_{}", i + 1),
        ));
    }
    fixtures.push(first);
    let locks = Arc::new(Mutex::new(HashSet::new()));
    for fixture in &mut fixtures {
        fixture.locks = Some(locks.clone());
    }
    let start = Barrier::new(8);
    let git = SlowGit243::default();
    std::thread::scope(|scope| {
        let handles: Vec<_> = fixtures
            .iter()
            .map(|fixture| {
                scope.spawn(|| {
                    start.wait();
                    fixture.run(&git, &|| Ok(()), true, None)
                })
            })
            .collect();
        for (handle, fixture) in handles.into_iter().zip(&fixtures) {
            handle
                .join()
                .unwrap()
                .expect("live allocator must not block another seat");
            fixture.assert_new(&fixture.tree);
        }
    });
    assert!(git.empty.load(Ordering::SeqCst));
    assert!(
        git.failures.load(Ordering::SeqCst) >= 7,
        "all seven peers see Git's failure"
    );
    assert!(locks.lock().unwrap().is_empty());
    assert!(!fixtures[0].repo.join(".git/wefton-kept").exists());
}

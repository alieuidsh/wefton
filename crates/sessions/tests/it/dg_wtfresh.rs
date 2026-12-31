use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{
    Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use wefton_contracts::child_env::ChildEnvironment;
use wefton_contracts::proto_vocab::ContextPolicy;
use wefton_execution_ports::process::{GitRunOutput, GitRunPort};
use wefton_feature_ports::{agents as ag, projects as pr};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_sessions::session_command::fresh_worktree::{
    FreshResetInputs, FreshResetRequest, reset_agent_worktree_for_fresh,
};
use wefton_state_ports::audit::{AuditPort, sanitized_audit_event_value};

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

struct Fixture {
    agent_id: String,
    project_id: String,
    worktree: Option<String>,
    repo: Option<String>,
    main_ref: Option<String>,
    verified: Option<wefton_foundation::git_repo::VerifiedGitFolder>,
}

impl Fixture {
    fn agent_record(&self) -> JsonValue {
        let mut fields = BTreeMap::from([
            ("id".to_owned(), JsonValue::String(self.agent_id.clone())),
            (
                "projectId".to_owned(),
                JsonValue::String(self.project_id.clone()),
            ),
            (
                "runtimePluginId".to_owned(),
                JsonValue::String("runtime.test".to_owned()),
            ),
            ("role".to_owned(), JsonValue::String("worker".to_owned())),
        ]);
        if let Some(worktree) = &self.worktree {
            fields.insert("worktree".to_owned(), JsonValue::String(worktree.clone()));
        }
        JsonValue::Object(fields)
    }
}

#[rustfmt::skip]
impl pr::ProjectService for Fixture {
    stubs! {
        fn get_project(project_id: &str) -> R<pr::ProjectRecord>;
        fn worktrees(project_id: &str) -> R<Vec<pr::WorktreeRecord>>;
        fn select_environment(project_id: &str) -> R<pr::EnvironmentSelection>;
        fn set_sandbox(request: &pr::SandboxSetRequest, mutate: Option<&mut pr::SandboxMutation>) -> R<pr::ProjectSandbox>;
        fn active_worktree_count(project_id: &str) -> R<usize>;
        fn open_project(name: &str, repo: Option<&str>, policy: Option<JsonValue>, actor: &str) -> R<pr::ProjectRecord>;
        fn effective_project_limits(project_id: &str) -> R<JsonValue>;
    }
    fn projects(&self) -> R<Vec<pr::ProjectRecord>> {
        Ok(vec![pr::ProjectRecord {
            id: self.project_id.clone(),
            name: "fixture".to_owned(),
            repo: self.repo.clone(),
            policy: JsonValue::Null,
            created_at: std::time::SystemTime::UNIX_EPOCH,
        }])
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

struct FixtureLock;
impl ag::AgentLockHandle for FixtureLock {
    fn path(&self) -> PathBuf {
        PathBuf::from("/fixture/locks/p1-a1")
    }
    fn token(&self) -> String {
        "fixture-token".to_owned()
    }
    fn lost(&self) -> bool {
        false
    }
    fn is_held(&self) -> bool {
        true
    }
    fn heartbeat(&self) -> R<()> {
        Ok(())
    }
    fn release(self: Box<Self>) -> R<()> {
        Ok(())
    }
}

#[rustfmt::skip]
impl ag::AgentService for Fixture {
    stubs! {
        fn roster(project_id: &str) -> R<Vec<ag::AgentRosterEntry>>;
        fn current_leader(project_id: &str) -> R<Option<String>>;
        fn admitted_work(project_id: &str) -> R<Vec<ag::AdmittedWorkSummary>>;
        fn bindings(project_id: &str) -> R<Vec<wefton_contracts::usage_records::UsageBinding>>;
        fn capabilities(runtime_id: &str) -> R<Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>>;
        fn list_agent_rows(project_id: &str, status: Option<&str>, role: Option<&str>, all: bool) -> R<Vec<JsonValue>>;
        fn spawn_agent(request: &ag::SpawnRequest) -> R<JsonValue>;
        fn retire_agent(request: &ag::RetireRequest) -> R<Vec<JsonValue>>;
        fn get_agent_refs(agent_id: &str) -> R<Vec<JsonValue>>;
        fn inspect_agent(agent_id: &str, limit: u32) -> R<JsonValue>;
        fn leader_status(project_id: &str) -> R<JsonValue>;
        fn transfer_leadership(project_id: &str, actor: &str, target_agent_id: &str, expected_epoch: u64) -> R<JsonValue>;
        fn insights_for(project_id: &str, actor: &str, since: Option<&str>, group_by: &[String], min_sample: u64) -> R<JsonValue>;
        fn say_agent(request: &wefton_feature_ports::messages::SayRequest) -> R<JsonValue>;
        fn ask_agent(request: &wefton_feature_ports::sessions::AskRequest) -> R<JsonValue>;
        fn begin_ask(request: &wefton_feature_ports::sessions::AskRequest) -> R<JsonValue>;
        fn wait_run(run_id: &str, timeout: std::time::Duration) -> R<JsonValue>;
        fn agent_runs(agent: Option<&str>, project_id: Option<&str>, finalize: Option<&str>, actor: Option<&str>, force: bool, reason: Option<&str>) -> R<Vec<JsonValue>>;
        fn request_status(project_id: &str, request_message_id: &str) -> R<JsonValue>;
        fn runner_status(project_id: &str, actor: &str) -> R<JsonValue>;
        fn active_worktree_count(project_id: &str) -> R<usize>;
    }
    fn get_agent(&self, agent_id: &str) -> R<JsonValue> {
        assert_eq!(agent_id, self.agent_id, "agent lookup");
        Ok(self.agent_record())
    }
    fn resolve_agent_id(&self, _: &str, _: Option<&str>) -> R<String> {
        Ok(self.agent_id.clone())
    }
    fn wait_agent_lock(&self, _: &ag::AgentLockRequest, _: std::time::Duration) -> R<Box<dyn ag::AgentLockHandle>> {
        Ok(Box::new(FixtureLock))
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
        let output = Command::new("git")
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

struct RealFs;
impl wefton_state_ports::filesystem::FilesystemPort for RealFs {
    fn entry_stat(&self, path: &Path) -> R<wefton_state_ports::filesystem::EntryStat> {
        let metadata = std::fs::metadata(path).map_err(|err| io_error("stat", err.to_string()))?;
        Ok(wefton_state_ports::filesystem::EntryStat {
            link_count: 1,
            modified: metadata
                .modified()
                .map_err(|err| io_error("stat", err.to_string()))?,
        })
    }
    fn real_path(&self, path: &Path) -> R<PathBuf> {
        std::fs::canonicalize(path).map_err(|err| io_error("canonicalize", err.to_string()))
    }
    fn readable_dir(&self, _path: &Path) -> R<bool> {
        Err(unsupported("readable_dir"))
    }
    fn checked_path(
        &self,
        _path: &Path,
        _allow_missing: bool,
    ) -> R<Box<dyn wefton_state_ports::filesystem::PinnedEntry>> {
        Err(unsupported("checked_path"))
    }
    fn acquire(
        &self,
        _request: &wefton_state_ports::filesystem::AcquisitionRequest,
    ) -> R<Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>> {
        Err(unsupported("acquire"))
    }
    fn allocate_disposable_copy(
        &self,
        _source: &wefton_state_ports::filesystem::AcquisitionRequest,
        _cwd: &Path,
        _parent: &Path,
    ) -> R<wefton_state_ports::filesystem::DisposableCopy> {
        Err(unsupported("allocate_disposable_copy"))
    }
}

#[derive(Default)]
struct AuditSink {
    plans: wefton_testkit::store::FakeStore,
    events: Mutex<Vec<JsonValue>>,
    seq: Mutex<u64>,
    fail_appends: AtomicBool,
}
impl AuditPort for AuditSink {
    fn read_tail(
        &self,
        _limit: usize,
        _on_read: &mut dyn FnMut(u64),
    ) -> R<Vec<wefton_state_ports::audit::AuditRecord>> {
        Err(unsupported("read_tail"))
    }
    fn read_since(
        &self,
        _after_seq: u64,
        _on_read: &mut dyn FnMut(u64),
    ) -> R<Vec<wefton_state_ports::audit::AuditRecord>> {
        Err(unsupported("read_since"))
    }
    fn append(
        &self,
        event: &wefton_state_ports::audit::SanitizedAuditEvent,
        _on_read: &mut dyn FnMut(u64),
    ) -> R<wefton_state_ports::audit::AuditRecord> {
        if self.fail_appends.load(Ordering::SeqCst) {
            return Err(io_error("audit", "audit unavailable".to_owned()));
        }
        let value = sanitized_audit_event_value(event).clone();
        self.events.lock().unwrap().push(value.clone());
        let mut seq = self.seq.lock().unwrap();
        *seq += 1;
        let record_value = value.clone();
        let (action, data) = match &record_value {
            JsonValue::Object(fields) => (
                match fields.get("action") {
                    Some(JsonValue::String(action)) => action.clone(),
                    _ => String::new(),
                },
                fields.get("data").cloned().unwrap_or(JsonValue::Null),
            ),
            _ => (String::new(), JsonValue::Null),
        };
        Ok(wefton_state_ports::audit::AuditRecord {
            seq: *seq,
            ts: std::time::SystemTime::UNIX_EPOCH,
            actor: "human:tester".to_owned(),
            action,
            scope: JsonValue::String("p1".to_owned()),
            correlation_id: JsonValue::String("s1".to_owned()),
            data,
            prev_hash: String::new(),
            hash: String::new(),
            raw: record_value,
        })
    }
    fn verify(
        &self,
        _options: &wefton_state_ports::audit::AuditVerifyOptions,
        _on_read: &mut dyn FnMut(u64),
    ) -> R<wefton_state_ports::audit::AuditVerification> {
        Err(unsupported("verify"))
    }
    fn archive(
        &self,
        _request: &wefton_state_ports::audit::AuditArchiveRequest,
        _on_read: &mut dyn FnMut(u64),
    ) -> R<wefton_state_ports::audit::AuditArchiveResult> {
        Err(unsupported("archive"))
    }
}

struct Setup {
    _root: wefton_testkit::TempDir,
    repo: PathBuf,
    tree: PathBuf,
    branch: String,
}

fn git(cwd: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .unwrap_or_else(|err| panic!("spawn git {}: {err}", args.join(" ")));
    assert!(
        output.status.success(),
        "git {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("git output is text")
}

fn write(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create parent");
    }
    std::fs::write(path, text).expect("write file");
}

fn setup(branch: &str) -> Setup {
    let root = wefton_testkit::TempDir::new("wefton dg_wtfresh 測試");
    let repo = root.join("repo");
    let tree = root.join("agent work 樹");
    std::fs::create_dir_all(&repo).expect("create repo dir");
    git(&repo, &["init"]);
    git(&repo, &["config", "user.email", "test@example.com"]);
    git(&repo, &["config", "user.name", "Test"]);
    git(&repo, &["config", "commit.gpgsign", "false"]);
    write(&repo.join("initial.txt"), "sentinel-initial-content");
    git(&repo, &["add", "initial.txt"]);
    git(&repo, &["commit", "-m", "initial"]);
    git(&repo, &["branch", "-M", "main"]);
    git(&repo, &["branch", branch]);
    git(&repo, &["worktree", "add", tree.to_str().unwrap(), branch]);
    Setup {
        _root: root,
        repo,
        tree,
        branch: branch.to_owned(),
    }
}

fn text_of(cwd: &Path, args: &[&str]) -> String {
    git(cwd, args).trim().to_owned()
}

#[allow(clippy::too_many_arguments)]
fn run_reset(
    fixture: &Fixture,
    git: &dyn GitRunPort,
    fs: &dyn wefton_state_ports::filesystem::FilesystemPort,
    audit: &AuditSink,
    fence_ok: bool,
    fresh: bool,
    context: Option<ContextPolicy>,
) -> R<wefton_sessions::session_command::fresh_worktree::FreshResetOutcome> {
    let env = ChildEnvironment::new();
    let held = wefton_foundation::redact::held_value_registry();
    let fence = || {
        if fence_ok {
            Ok(())
        } else {
            Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "agent lifecycle lock was lost; later effects were fenced".to_owned(),
                details: BTreeMap::from([(
                    "reason".to_owned(),
                    JsonValue::String("agent_lock_lost".to_owned()),
                )]),
            })
        }
    };
    let inputs = FreshResetInputs {
        project_store: &audit.plans,
        agents: fixture,
        projects: fixture,
        git,
        env: &env,
        filesystem: fs,
        audit,
        held: &held,
        fence: &fence,
        reopen_command: None,
        now: std::time::SystemTime::now(),
    };
    let request = FreshResetRequest {
        agent_id: &fixture.agent_id,
        project_id: &fixture.project_id,
        actor: "human:tester",
        session_id: "s1",
        fresh,
        context,
    };
    reset_agent_worktree_for_fresh(&inputs, &request)
}

fn fixture_for(setup: &Setup, repo: Option<PathBuf>) -> Fixture {
    Fixture {
        agent_id: "agent_1".to_owned(),
        project_id: "p1".to_owned(),
        worktree: Some(setup.tree.to_str().unwrap().to_owned()),
        repo: repo
            .or(Some(setup.repo.clone()))
            .map(|path| path.to_str().unwrap().to_owned()),
        main_ref: None,
        verified: None,
    }
}

/// Folders beside the tree that a fresh reset moved aside, oldest first.
fn moved_siblings(tree: &Path) -> Vec<PathBuf> {
    let base = tree
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let prefix = format!("{base}.fresh-moved.");
    let parent = tree.parent().unwrap_or(Path::new("."));
    let mut out: Vec<PathBuf> = std::fs::read_dir(parent)
        .expect("list tree parent")
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with(&prefix))
        })
        .collect();
    out.sort();
    out
}

fn worktree_list(repo: &Path) -> String {
    let output = Command::new("git")
        .args(["worktree", "list", "--porcelain"])
        .current_dir(repo)
        .output()
        .expect("list worktrees");
    assert!(output.status.success(), "list worktrees");
    String::from_utf8(output.stdout).expect("worktree list is text")
}

fn moved_holds(moved: &str, file: &str, want: &str) -> bool {
    std::fs::read_to_string(Path::new(moved).join(file)).is_ok_and(|got| got == want)
}

fn unmerged_setup() -> (Setup, String) {
    let setup = setup("agent-branch");
    write(&setup.tree.join("feature.txt"), "sentinel-feature-content");
    git(&setup.tree, &["add", "feature.txt"]);
    git(&setup.tree, &["commit", "-m", "feature"]);
    let old_tip = text_of(&setup.tree, &["rev-parse", "HEAD"]);
    let main_tip = text_of(&setup.repo, &["rev-parse", "main"]);
    assert_ne!(old_tip, main_tip, "branch is unmerged");
    (setup, old_tip)
}

fn dirty_setup() -> Setup {
    let setup = setup("agent-branch");
    write(&setup.tree.join("initial.txt"), "dirty");
    write(&setup.tree.join("notes.txt"), "sentinel-untracked");
    setup
}

fn tree_holds_dirt(tree: &Path) -> bool {
    std::fs::read_to_string(tree.join("initial.txt")).is_ok_and(|got| got == "dirty")
        && std::fs::read_to_string(tree.join("notes.txt"))
            .is_ok_and(|got| got == "sentinel-untracked")
}

fn audit_names_moved(audit: &AuditSink) -> bool {
    audit.events.lock().unwrap().iter().any(|event| {
        let JsonValue::Object(fields) = event else {
            return false;
        };
        let Some(JsonValue::Object(data)) = fields.get("data") else {
            return false;
        };
        matches!(data.get("movedTo"), Some(JsonValue::String(to)) if !to.is_empty())
            && matches!(data.get("showCommand"), Some(JsonValue::String(cmd)) if !cmd.is_empty())
    })
}

#[test]
fn merged_branch_moves_aside_and_starts_at_main() {
    let setup = setup("agent-branch");
    git(&setup.repo, &["merge", "--ff-only", &setup.branch]);
    let main_tip = text_of(&setup.repo, &["rev-parse", "main"]);
    let fixture = fixture_for(&setup, None);
    let (git, fs, audit) = (RealGit, RealFs, AuditSink::default());
    let outcome = run_reset(&fixture, &git, &fs, &audit, true, true, None).expect("reset");
    assert!(outcome.reset, "a Fresh turn resets");
    assert_eq!(outcome.old_branch.as_deref(), Some("agent-branch"));
    let moved = outcome.moved_to.clone().expect("moved folder");
    assert_eq!(moved_siblings(&setup.tree).len(), 1, "one moved folder");
    assert_eq!(
        std::fs::canonicalize(&moved_siblings(&setup.tree)[0]).unwrap(),
        std::fs::canonicalize(&moved).unwrap(),
        "the answer names the moved folder"
    );
    let show = outcome.show_command.clone().expect("show command");
    assert!(show.contains(&moved), "the show command names it: {show}");
    let new_branch = outcome.new_branch.clone().expect("new branch");
    assert!(
        new_branch.starts_with("wefton/fresh/"),
        "fresh branch shape"
    );
    assert_eq!(
        text_of(&setup.tree, &["rev-parse", "HEAD"]),
        main_tip,
        "new worktree is at main"
    );
    assert_eq!(
        text_of(&setup.tree, &["rev-parse", "--abbrev-ref", "HEAD"]),
        new_branch
    );
    assert_eq!(
        text_of(Path::new(&moved), &["rev-parse", "--abbrev-ref", "HEAD"]),
        "agent-branch",
        "the moved folder keeps its branch"
    );
    let list = worktree_list(&setup.repo);
    assert!(
        list.contains(&moved) && list.contains(setup.tree.to_str().unwrap()),
        "both worktrees are registered:\n{list}"
    );
    let events = audit.events.lock().unwrap();
    assert_eq!(events.len(), 1, "exactly one audit event");
    let JsonValue::Object(fields) = &events[0] else {
        panic!("audit event is an object");
    };
    assert_eq!(
        fields.get("action"),
        Some(&JsonValue::String("worktree.reset".to_owned()))
    );
    let JsonValue::Object(data) = fields.get("data").expect("audit data") else {
        panic!("audit data is an object");
    };
    assert_eq!(data.get("movedTo"), Some(&JsonValue::String(moved.clone())));
    assert_eq!(
        data.get("showCommand"),
        Some(&JsonValue::String(show.clone()))
    );
    assert_eq!(data.get("newBranch"), Some(&JsonValue::String(new_branch)));
    drop(events);
    // The named command runs and shows the moved tree's state.
    let shown = Command::new("sh")
        .args(["-c", &show])
        .output()
        .expect("run show command");
    assert!(shown.status.success(), "the show command runs: {show}");
}

#[test]
fn committed_unmerged_branch_moves_aside_whole() {
    let (setup, old_tip) = unmerged_setup();
    let main_tip = text_of(&setup.repo, &["rev-parse", "main"]);
    let fixture = fixture_for(&setup, None);
    let (git, fs, audit) = (RealGit, RealFs, AuditSink::default());
    let outcome = run_reset(
        &fixture,
        &git,
        &fs,
        &audit,
        true,
        false,
        Some(ContextPolicy::Fresh),
    )
    .expect("reset");
    assert!(outcome.reset);
    let moved = outcome.moved_to.clone().expect("moved folder");
    assert_eq!(
        text_of(Path::new(&moved), &["rev-parse", "HEAD"]),
        old_tip,
        "the moved folder keeps the old tip"
    );
    assert_eq!(
        text_of(Path::new(&moved), &["rev-parse", "--abbrev-ref", "HEAD"]),
        "agent-branch",
        "the moved folder keeps its branch"
    );
    assert_eq!(
        std::fs::read_to_string(Path::new(&moved).join("feature.txt")).unwrap(),
        "sentinel-feature-content",
        "the moved folder keeps the committed work"
    );
    assert_eq!(
        text_of(&setup.repo, &["rev-parse", "agent-branch"]),
        old_tip,
        "the old branch does not move"
    );
    assert_eq!(text_of(&setup.tree, &["rev-parse", "HEAD"]), main_tip);
    assert_eq!(audit.events.lock().unwrap().len(), 1, "one audit event");
    assert!(
        audit_names_moved(&audit),
        "the audit names the moved folder"
    );
}

#[test]
fn ignored_build_cache_moves_aside_with_the_tree() {
    let setup = setup("agent-branch");
    write(&setup.tree.join(".gitignore"), "target/\n");
    git(&setup.tree, &["add", ".gitignore"]);
    git(&setup.tree, &["commit", "-m", "ignore target"]);
    git(&setup.repo, &["merge", "--ff-only", &setup.branch]);
    write(
        &setup.tree.join("target").join("cache.bin"),
        "sentinel-cache-bytes",
    );
    let fixture = fixture_for(&setup, None);
    let (git, fs, audit) = (RealGit, RealFs, AuditSink::default());
    let outcome = run_reset(&fixture, &git, &fs, &audit, true, true, None).expect("reset");
    assert!(outcome.reset);
    let moved = outcome.moved_to.clone().expect("moved folder");
    assert!(
        Path::new(&moved).join("target").join("cache.bin").exists(),
        "ignored build cache stands in the moved folder"
    );
    assert_eq!(
        std::fs::read_to_string(Path::new(&moved).join("target").join("cache.bin")).unwrap(),
        "sentinel-cache-bytes"
    );
    assert!(
        !setup.tree.join("target").exists(),
        "the new tree starts without the cache"
    );
    assert_eq!(
        text_of(&setup.tree, &["rev-parse", "HEAD"]),
        text_of(&setup.repo, &["rev-parse", "main"])
    );
}

#[test]
fn leaselife_uncommitted_change_moves_aside_then_resets() {
    let setup = setup("agent-branch");
    write(&setup.tree.join("initial.txt"), "dirty");
    let fixture = fixture_for(&setup, None);
    let (git, fs, audit) = (RealGit, RealFs, AuditSink::default());
    let outcome = run_reset(&fixture, &git, &fs, &audit, true, true, None).expect("reset moves");
    assert!(outcome.reset, "fresh resets with uncommitted work");
    let moved = outcome.moved_to.clone().expect("moved folder");
    assert!(
        moved_holds(&moved, "initial.txt", "dirty"),
        "the moved folder holds the uncommitted work"
    );
    assert_eq!(
        std::fs::read_to_string(setup.tree.join("initial.txt")).unwrap(),
        "sentinel-initial-content",
        "the new tree has main's content"
    );
    assert_eq!(
        text_of(&setup.tree, &["rev-parse", "HEAD"]),
        text_of(&setup.repo, &["rev-parse", "main"]),
        "the new tree is fresh at main"
    );
    let events = audit.events.lock().unwrap();
    assert_eq!(events.len(), 1, "exactly one audit event");
    drop(events);
    assert!(
        audit_names_moved(&audit),
        "the audit names the moved folder"
    );
}

#[test]
fn leaselife_untracked_file_moves_aside_then_resets() {
    let setup = setup("agent-branch");
    write(&setup.tree.join("notes.txt"), "sentinel-untracked");
    let fixture = fixture_for(&setup, None);
    let (git, fs, audit) = (RealGit, RealFs, AuditSink::default());
    let outcome = run_reset(&fixture, &git, &fs, &audit, true, true, None).expect("reset moves");
    assert!(outcome.reset, "fresh resets with untracked work");
    let moved = outcome.moved_to.clone().expect("moved folder");
    assert!(
        moved_holds(&moved, "notes.txt", "sentinel-untracked"),
        "the moved folder holds the untracked file"
    );
    assert!(
        !setup.tree.join("notes.txt").exists(),
        "the new tree has no untracked leftovers"
    );
    assert_eq!(
        text_of(&setup.tree, &["rev-parse", "HEAD"]),
        text_of(&setup.repo, &["rev-parse", "main"]),
        "the new tree is fresh at main"
    );
}

#[test]
fn compact_turn_never_touches_the_worktree() {
    let setup = setup("agent-branch");
    write(&setup.tree.join("initial.txt"), "dirty");
    let before = text_of(&setup.tree, &["rev-parse", "HEAD"]);
    let fixture = fixture_for(&setup, None);
    let (git, fs, audit) = (RealGit, RealFs, AuditSink::default());
    let outcome = run_reset(
        &fixture,
        &git,
        &fs,
        &audit,
        true,
        false,
        Some(ContextPolicy::Compact),
    )
    .expect("compact skips");
    assert!(!outcome.reset, "Compact never resets");
    assert_eq!(text_of(&setup.tree, &["rev-parse", "HEAD"]), before);
    assert!(moved_siblings(&setup.tree).is_empty(), "nothing moved");
    assert!(audit.events.lock().unwrap().is_empty(), "no audit");
}

#[test]
fn another_agents_tree_is_never_touched() {
    let own = setup("agent-branch");
    let foreign = setup("foreign-branch");
    let foreign_before = text_of(&foreign.tree, &["rev-parse", "HEAD"]);
    let own_before = text_of(&own.tree, &["rev-parse", "HEAD"]);
    let mut fixture = fixture_for(&own, None);
    fixture.worktree = Some(foreign.tree.to_str().unwrap().to_owned());
    let (git, fs, audit) = (RealGit, RealFs, AuditSink::default());
    let error = run_reset(&fixture, &git, &fs, &audit, true, true, None).expect_err("refused");
    assert_eq!(error.code, ErrorCode::IntegrityFailure);
    assert_eq!(
        text_of(&foreign.tree, &["rev-parse", "HEAD"]),
        foreign_before,
        "foreign tree untouched"
    );
    assert_eq!(
        text_of(&own.tree, &["rev-parse", "HEAD"]),
        own_before,
        "own tree untouched"
    );
    assert!(moved_siblings(&own.tree).is_empty(), "nothing moved aside");
    assert!(
        moved_siblings(&foreign.tree).is_empty(),
        "nothing moved aside"
    );
    assert!(audit.events.lock().unwrap().is_empty(), "no audit");
}

#[test]
fn project_without_repo_skips_the_reset() {
    let setup = setup("agent-branch");
    write(&setup.tree.join("initial.txt"), "dirty");
    let before = text_of(&setup.tree, &["rev-parse", "HEAD"]);
    let mut fixture = fixture_for(&setup, None);
    fixture.repo = None;
    let (git, fs, audit) = (RealGit, RealFs, AuditSink::default());
    let outcome = run_reset(&fixture, &git, &fs, &audit, true, true, None).expect("skips");
    assert!(!outcome.reset, "no repo means nothing to reset");
    assert_eq!(text_of(&setup.tree, &["rev-parse", "HEAD"]), before);
    assert_eq!(
        std::fs::read_to_string(setup.tree.join("initial.txt")).unwrap(),
        "dirty"
    );
    assert!(moved_siblings(&setup.tree).is_empty(), "nothing moved");
    assert!(audit.events.lock().unwrap().is_empty(), "no audit");
}

#[test]
fn project_repo_itself_is_never_touched() {
    let setup = setup("agent-branch");
    let repo_before = text_of(&setup.repo, &["rev-parse", "--abbrev-ref", "HEAD"]);
    let mut fixture = fixture_for(&setup, None);
    fixture.worktree = Some(setup.repo.to_str().unwrap().to_owned());
    let (git, fs, audit) = (RealGit, RealFs, AuditSink::default());
    let error = run_reset(&fixture, &git, &fs, &audit, true, true, None).expect_err("refused");
    assert_eq!(error.code, ErrorCode::IntegrityFailure);
    assert_eq!(
        text_of(&setup.repo, &["rev-parse", "--abbrev-ref", "HEAD"]),
        repo_before
    );
    assert!(moved_siblings(&setup.repo).is_empty(), "nothing moved");
    assert!(audit.events.lock().unwrap().is_empty(), "no audit");
}

#[test]
fn lost_fence_refuses_before_any_git_runs() {
    struct CountingGit {
        calls: AtomicUsize,
    }
    impl GitRunPort for CountingGit {
        fn run_git(
            &self,
            _cwd: &Path,
            _args: &[String],
            _env: &ChildEnvironment,
            _input: Option<&[u8]>,
            _repo: &wefton_foundation::git_repo::GitRepo,
        ) -> R<GitRunOutput> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Err(unsupported("git"))
        }
    }
    let setup = setup("agent-branch");
    git(&setup.repo, &["merge", "--ff-only", &setup.branch]);
    let fixture = fixture_for(&setup, None);
    let counting = CountingGit {
        calls: AtomicUsize::new(0),
    };
    let fs = RealFs;
    let audit = AuditSink::default();
    let env = ChildEnvironment::new();
    let held = wefton_foundation::redact::held_value_registry();
    let fence = || {
        Err(WeftonError {
            code: ErrorCode::Conflict,
            message: "agent lifecycle lock was lost; later effects were fenced".to_owned(),
            details: BTreeMap::from([(
                "reason".to_owned(),
                JsonValue::String("agent_lock_lost".to_owned()),
            )]),
        })
    };
    let inputs = FreshResetInputs {
        project_store: &audit.plans,
        agents: &fixture,
        projects: &fixture,
        git: &counting,
        env: &env,
        filesystem: &fs,
        audit: &audit,
        held: &held,
        fence: &fence,
        reopen_command: None,
        now: std::time::SystemTime::now(),
    };
    let request = FreshResetRequest {
        agent_id: &fixture.agent_id,
        project_id: &fixture.project_id,
        actor: "human:tester",
        session_id: "s1",
        fresh: true,
        context: None,
    };
    let error = reset_agent_worktree_for_fresh(&inputs, &request).expect_err("fenced");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("agent_lock_lost".to_owned()))
    );
    assert_eq!(
        counting.calls.load(Ordering::SeqCst),
        0,
        "no git runs once fenced"
    );
    assert!(moved_siblings(&setup.tree).is_empty(), "nothing moved");
    assert!(audit.events.lock().unwrap().is_empty(), "no audit");
}

#[test]
fn locked_worktree_refuses_with_nothing_changed() {
    let setup = dirty_setup();
    git(
        &setup.repo,
        &[
            "worktree",
            "lock",
            "--reason",
            "busy",
            setup.tree.to_str().unwrap(),
        ],
    );
    let head_before = text_of(&setup.tree, &["rev-parse", "HEAD"]);
    let fixture = fixture_for(&setup, None);
    let (git, fs, audit) = (RealGit, RealFs, AuditSink::default());
    let error =
        run_reset(&fixture, &git, &fs, &audit, true, true, None).expect_err("locked move refuses");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("fresh_reset_move_refused".to_owned())),
        "the refusal names its reason: {error:?}"
    );
    assert!(
        error.message.contains("agent-branch"),
        "names the branch: {}",
        error.message
    );
    assert!(
        error.message.contains("nothing was changed") && error.message.contains("未做任何變更"),
        "one sentence, nothing changed: {}",
        error.message
    );
    assert_eq!(
        error.details.get("branch"),
        Some(&JsonValue::String("agent-branch".to_owned())),
        "the whole branch stands in the details"
    );
    assert_eq!(text_of(&setup.tree, &["rev-parse", "HEAD"]), head_before);
    assert!(tree_holds_dirt(&setup.tree), "the tree is untouched");
    assert!(moved_siblings(&setup.tree).is_empty(), "nothing moved");
    assert!(
        audit.events.lock().unwrap().is_empty(),
        "no audit on refusal"
    );
}

#[test]
fn moved_name_stays_short_for_a_very_long_branch() {
    let branch = format!("projects/{}/{}", "a".repeat(110), "b".repeat(110));
    let setup = setup(&branch);
    write(&setup.tree.join("initial.txt"), "dirty");
    let fixture = fixture_for(&setup, None);
    let (git, fs, audit) = (RealGit, RealFs, AuditSink::default());
    let outcome = run_reset(&fixture, &git, &fs, &audit, true, true, None).expect("reset moves");
    let moved = outcome.moved_to.clone().expect("moved folder");
    let name = Path::new(&moved)
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert!(
        name.len() < 200,
        "the moved name stays short for a 220-char branch: {name}"
    );
    assert!(
        name.contains(".fresh-moved."),
        "the moved name carries the marker: {name}"
    );
    assert!(
        moved_holds(&moved, "initial.txt", "dirty"),
        "the moved folder holds the work"
    );
    assert_eq!(outcome.old_branch.as_deref(), Some(branch.as_str()));
}

#[test]
fn ignored_file_tracked_on_main_moves_aside_whole() {
    // No refusal any more: the ignored file moves aside with the folder, and
    // the new tree takes main's version. Nothing is overwritten in place.
    let setup = setup("agent-branch");
    write(&setup.tree.join(".gitignore"), "local.txt\n");
    git(&setup.tree, &["add", ".gitignore"]);
    git(&setup.tree, &["commit", "-m", "ignore local"]);
    write(&setup.tree.join("local.txt"), "sentinel-local-work");
    write(&setup.repo.join("local.txt"), "main-version");
    git(&setup.repo, &["add", "local.txt"]);
    git(&setup.repo, &["commit", "-m", "track local on main"]);
    let fixture = fixture_for(&setup, None);
    let (git, fs, audit) = (RealGit, RealFs, AuditSink::default());
    let outcome = run_reset(&fixture, &git, &fs, &audit, true, true, None).expect("reset moves");
    let moved = outcome.moved_to.clone().expect("moved folder");
    assert_eq!(
        std::fs::read_to_string(Path::new(&moved).join("local.txt")).expect("ignored file kept"),
        "sentinel-local-work",
        "ignored file stands byte-identical in the moved folder"
    );
    assert_eq!(
        std::fs::read_to_string(setup.tree.join("local.txt")).unwrap(),
        "main-version",
        "the new tree takes main's version"
    );
    assert_eq!(audit.events.lock().unwrap().len(), 1, "one audit event");
}

#[test]
fn ignored_dir_over_a_main_file_moves_aside_whole() {
    let setup = setup("agent-branch");
    write(&setup.tree.join(".gitignore"), "slot/\n");
    git(&setup.tree, &["add", ".gitignore"]);
    git(&setup.tree, &["commit", "-m", "ignore slot dir"]);
    write(
        &setup.tree.join("slot").join("data"),
        "sentinel-ignored-slot-data",
    );
    write(&setup.repo.join("slot"), "sentinel-main-slot-file");
    git(&setup.repo, &["add", "slot"]);
    git(&setup.repo, &["commit", "-m", "track slot file on main"]);
    let fixture = fixture_for(&setup, None);
    let (git, fs, audit) = (RealGit, RealFs, AuditSink::default());
    let outcome = run_reset(&fixture, &git, &fs, &audit, true, true, None).expect("reset moves");
    let moved = outcome.moved_to.clone().expect("moved folder");
    assert_eq!(
        std::fs::read_to_string(Path::new(&moved).join("slot").join("data"))
            .expect("ignored content kept"),
        "sentinel-ignored-slot-data",
        "ignored directory content stands in the moved folder"
    );
    assert_eq!(
        std::fs::read_to_string(setup.tree.join("slot")).unwrap(),
        "sentinel-main-slot-file",
        "the new tree takes main's file"
    );
}

#[test]
fn ignored_file_under_a_main_dir_moves_aside_whole() {
    let setup = setup("agent-branch");
    write(&setup.tree.join(".gitignore"), "/slot\n");
    git(&setup.tree, &["add", ".gitignore"]);
    git(&setup.tree, &["commit", "-m", "ignore slot file"]);
    write(&setup.tree.join("slot"), "sentinel-ignored-slot-file");
    std::fs::create_dir_all(setup.repo.join("slot")).expect("create slot dir on main");
    write(
        &setup.repo.join("slot").join("data"),
        "sentinel-main-slot-data",
    );
    git(&setup.repo, &["add", "slot/data"]);
    git(&setup.repo, &["commit", "-m", "track slot dir on main"]);
    let fixture = fixture_for(&setup, None);
    let (git, fs, audit) = (RealGit, RealFs, AuditSink::default());
    let outcome = run_reset(&fixture, &git, &fs, &audit, true, true, None).expect("reset moves");
    let moved = outcome.moved_to.clone().expect("moved folder");
    assert_eq!(
        std::fs::read_to_string(Path::new(&moved).join("slot")).expect("ignored file kept"),
        "sentinel-ignored-slot-file",
        "ignored file stands in the moved folder"
    );
    assert_eq!(
        std::fs::read_to_string(setup.tree.join("slot").join("data")).unwrap(),
        "sentinel-main-slot-data",
        "the new tree takes main's directory"
    );
}

/// Fail one git shape: `worktree move` (the move), `worktree add` (the new
/// tree), or the move-back (a move whose source is already moved aside).
struct FailGit {
    inner: RealGit,
    fail_move: bool,
    fail_add: bool,
    fail_move_back: bool,
}

impl GitRunPort for FailGit {
    fn run_git(
        &self,
        cwd: &Path,
        args: &[String],
        env: &ChildEnvironment,
        input: Option<&[u8]>,
        repo: &wefton_foundation::git_repo::GitRepo,
    ) -> R<GitRunOutput> {
        let words: Vec<&str> = args.iter().map(String::as_str).collect();
        let is_move = matches!(words.as_slice(), ["worktree", "move", ..]);
        let is_add = matches!(words.as_slice(), ["worktree", "add", ..]);
        if is_add && self.fail_add {
            return Err(io_error(
                "spawn git worktree add",
                "injected add failure".into(),
            ));
        }
        if is_move {
            let back = words
                .get(2)
                .is_some_and(|src| src.contains(".fresh-moved."));
            if (back && self.fail_move_back) || (!back && self.fail_move) {
                return Err(io_error(
                    "spawn git worktree move",
                    "injected move failure".into(),
                ));
            }
        }
        self.inner.run_git(cwd, args, env, input, repo)
    }
}

struct FreshBranchExecErrorGit {
    inner: RealGit,
}

impl GitRunPort for FreshBranchExecErrorGit {
    fn run_git(
        &self,
        cwd: &Path,
        args: &[String],
        env: &ChildEnvironment,
        input: Option<&[u8]>,
        repo: &wefton_foundation::git_repo::GitRepo,
    ) -> R<GitRunOutput> {
        if args.first().map(String::as_str) == Some("check-ref-format")
            && args
                .get(1)
                .is_some_and(|name| name.starts_with("wefton/fresh/"))
        {
            return Err(io_error(
                "spawn git check-ref-format",
                "injected fresh-branch execution failure".to_owned(),
            ));
        }
        self.inner.run_git(cwd, args, env, input, repo)
    }
}

/// Occupy the first moved name before the move runs: git refuses with
/// "already exists" and the reset takes the next free name.
struct OccupyTargetGit {
    inner: RealGit,
    fired: AtomicBool,
}

impl GitRunPort for OccupyTargetGit {
    fn run_git(
        &self,
        cwd: &Path,
        args: &[String],
        env: &ChildEnvironment,
        input: Option<&[u8]>,
        repo: &wefton_foundation::git_repo::GitRepo,
    ) -> R<GitRunOutput> {
        let words: Vec<&str> = args.iter().map(String::as_str).collect();
        if let ["worktree", "move", _src, dst] = words.as_slice()
            && dst.contains(".fresh-moved.")
            && !self.fired.swap(true, Ordering::SeqCst)
        {
            // Non-empty: git moves *into* an empty dir instead of refusing.
            std::fs::create_dir_all(dst).expect("occupy moved name");
            std::fs::write(Path::new(dst).join("occupant.txt"), "occupant")
                .expect("occupy moved name");
        }
        self.inner.run_git(cwd, args, env, input, repo)
    }
}

#[test]
fn move_execution_error_refuses_with_nothing_changed() {
    let setup = dirty_setup();
    let head_before = text_of(&setup.tree, &["rev-parse", "HEAD"]);
    let fixture = fixture_for(&setup, None);
    let git = FailGit {
        inner: RealGit,
        fail_move: true,
        fail_add: false,
        fail_move_back: false,
    };
    let audit = AuditSink::default();
    let error = run_reset(&fixture, &git, &RealFs, &audit, true, true, None)
        .expect_err("move execution failure refuses");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("fresh_reset_move_refused".to_owned())),
        "the refusal names its reason: {error:?}"
    );
    assert!(
        error.message.contains("nothing was changed"),
        "nothing changed: {}",
        error.message
    );
    assert_eq!(text_of(&setup.tree, &["rev-parse", "HEAD"]), head_before);
    assert!(tree_holds_dirt(&setup.tree), "the tree is untouched");
    assert!(moved_siblings(&setup.tree).is_empty(), "nothing moved");
    assert!(
        audit.events.lock().unwrap().is_empty(),
        "no audit on refusal"
    );
}

#[test]
fn moved_name_created_concurrently_takes_the_next_name() {
    let setup = dirty_setup();
    let fixture = fixture_for(&setup, None);
    let git = OccupyTargetGit {
        inner: RealGit,
        fired: AtomicBool::new(false),
    };
    let audit = AuditSink::default();
    let outcome =
        run_reset(&fixture, &git, &RealFs, &audit, true, true, None).expect("reset moves");
    let moved = outcome.moved_to.clone().expect("moved folder");
    assert!(
        moved.ends_with("-1"),
        "the reset takes the next free name: {moved}"
    );
    assert!(
        moved_holds(&moved, "initial.txt", "dirty"),
        "the moved folder holds the work"
    );
    assert_eq!(moved_siblings(&setup.tree).len(), 2, "occupant plus moved");
    assert_eq!(
        text_of(&setup.tree, &["rev-parse", "HEAD"]),
        text_of(&setup.repo, &["rev-parse", "main"]),
        "the new tree is fresh at main"
    );
}

#[test]
fn add_execution_error_moves_the_folder_back() {
    let setup = dirty_setup();
    let head_before = text_of(&setup.tree, &["rev-parse", "HEAD"]);
    let fixture = fixture_for(&setup, None);
    let git = FailGit {
        inner: RealGit,
        fail_move: false,
        fail_add: true,
        fail_move_back: false,
    };
    let audit = AuditSink::default();
    let error = run_reset(&fixture, &git, &RealFs, &audit, true, true, None)
        .expect_err("add execution failure errors");
    assert_eq!(error.code, ErrorCode::IoError);
    assert!(
        error.message.contains("moved back"),
        "the error says the folder was moved back: {}",
        error.message
    );
    // The old tree stands at its place, whole.
    assert_eq!(text_of(&setup.tree, &["rev-parse", "HEAD"]), head_before);
    assert_eq!(
        text_of(&setup.tree, &["rev-parse", "--abbrev-ref", "HEAD"]),
        "agent-branch"
    );
    assert!(tree_holds_dirt(&setup.tree), "the work is back in place");
    assert!(moved_siblings(&setup.tree).is_empty(), "nothing left aside");
    assert!(
        audit.events.lock().unwrap().is_empty(),
        "no audit on failure"
    );
}

#[test]
fn add_failure_without_restore_names_the_moved_folder_and_retries() {
    let setup = dirty_setup();
    let fixture = fixture_for(&setup, None);
    let git = FailGit {
        inner: RealGit,
        fail_move: false,
        fail_add: true,
        fail_move_back: true,
    };
    let audit = AuditSink::default();
    let error = run_reset(&fixture, &git, &RealFs, &audit, true, true, None)
        .expect_err("add failure without restore errors");
    let JsonValue::String(moved) = error.details.get("movedTo").expect("movedTo") else {
        panic!("movedTo is a string: {error:?}");
    };
    assert!(
        error.message.contains(moved),
        "the answer names the moved folder: {}",
        error.message
    );
    assert!(
        error.message.contains("retry the fresh turn"),
        "the answer names the retry: {}",
        error.message
    );
    assert!(
        moved_holds(moved, "initial.txt", "dirty"),
        "the moved folder holds the work"
    );
    assert!(!setup.tree.exists(), "the old place is empty");
    // The retry completes it: both are found again.
    let done = run_reset(&fixture, &RealGit, &RealFs, &audit, true, true, None)
        .expect("the retry completes the reset");
    assert!(done.reset);
    assert_eq!(done.moved_to.as_deref(), Some(moved.as_str()));
    assert_eq!(
        text_of(&setup.tree, &["rev-parse", "HEAD"]),
        text_of(&setup.repo, &["rev-parse", "main"]),
        "the new tree is fresh at main"
    );
    assert_eq!(audit.events.lock().unwrap().len(), 1, "one audit event");
    assert!(
        audit_names_moved(&audit),
        "the audit names the moved folder"
    );
}

#[test]
fn fresh_branch_error_names_the_moved_folder_and_retries() {
    let (setup, _old_tip) = unmerged_setup();
    let fixture = fixture_for(&setup, None);
    let git = FreshBranchExecErrorGit { inner: RealGit };
    let audit = AuditSink::default();
    let error = run_reset(&fixture, &git, &RealFs, &audit, true, true, None)
        .expect_err("fresh-branch execution failure");
    let JsonValue::String(moved) = error.details.get("movedTo").expect("movedTo") else {
        panic!("movedTo is a string: {error:?}");
    };
    assert!(
        error.message.contains(moved),
        "the answer names the moved folder: {}",
        error.message
    );
    assert!(!setup.tree.exists(), "the old place is empty");
    let done = run_reset(&fixture, &RealGit, &RealFs, &audit, true, true, None)
        .expect("the retry completes the reset");
    assert!(done.reset);
    assert_eq!(done.moved_to.as_deref(), Some(moved.as_str()));
    assert_eq!(
        text_of(&setup.tree, &["rev-parse", "HEAD"]),
        text_of(&setup.repo, &["rev-parse", "main"])
    );
    assert_eq!(audit.events.lock().unwrap().len(), 1, "one audit event");
}

#[test]
fn status_failure_refuses_before_any_move() {
    struct StatusErrorGit {
        inner: RealGit,
    }
    impl GitRunPort for StatusErrorGit {
        fn run_git(
            &self,
            cwd: &Path,
            args: &[String],
            env: &ChildEnvironment,
            input: Option<&[u8]>,
            repo: &wefton_foundation::git_repo::GitRepo,
        ) -> R<GitRunOutput> {
            if args.first().map(String::as_str) == Some("status") {
                return Err(io_error(
                    "spawn git status",
                    "injected status failure".into(),
                ));
            }
            self.inner.run_git(cwd, args, env, input, repo)
        }
    }
    let setup = dirty_setup();
    let head_before = text_of(&setup.tree, &["rev-parse", "HEAD"]);
    let fixture = fixture_for(&setup, None);
    let git = StatusErrorGit { inner: RealGit };
    let audit = AuditSink::default();
    let error = run_reset(&fixture, &git, &RealFs, &audit, true, true, None)
        .expect_err("status failure errors");
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(text_of(&setup.tree, &["rev-parse", "HEAD"]), head_before);
    assert!(tree_holds_dirt(&setup.tree), "the tree is untouched");
    assert!(moved_siblings(&setup.tree).is_empty(), "nothing moved");
    assert!(audit.events.lock().unwrap().is_empty(), "no audit");
}

#[test]
fn interrupted_move_is_completed_by_the_next_turn() {
    // A turn killed after `git worktree move`: the folder stands aside,
    // registered, and the old place is empty. The next turn finds both.
    let setup = dirty_setup();
    let moved = setup
        .tree
        .parent()
        .unwrap()
        .join("agent work 樹.fresh-moved.20261230-120000.agent-branch");
    git(
        &setup.repo,
        &[
            "worktree",
            "move",
            setup.tree.to_str().unwrap(),
            moved.to_str().unwrap(),
        ],
    );
    assert!(!setup.tree.exists(), "the old place is empty");
    let fixture = fixture_for(&setup, None);
    let audit = AuditSink::default();
    let outcome =
        run_reset(&fixture, &RealGit, &RealFs, &audit, true, true, None).expect("retry completes");
    assert!(outcome.reset);
    assert_eq!(
        std::fs::canonicalize(outcome.moved_to.as_deref().unwrap()).unwrap(),
        std::fs::canonicalize(&moved).unwrap(),
        "the answer names the moved folder"
    );
    assert_eq!(outcome.old_branch.as_deref(), Some("agent-branch"));
    assert!(
        moved_holds(moved.to_str().unwrap(), "initial.txt", "dirty"),
        "the moved folder holds the work"
    );
    assert_eq!(
        text_of(&setup.tree, &["rev-parse", "HEAD"]),
        text_of(&setup.repo, &["rev-parse", "main"]),
        "the new tree is fresh at main"
    );
    assert_eq!(audit.events.lock().unwrap().len(), 1, "one audit event");
    assert!(
        audit_names_moved(&audit),
        "the audit names the moved folder"
    );
}

#[test]
fn several_moved_folders_with_a_missing_tree_are_refused_as_ambiguous() {
    let setup = dirty_setup();
    let parent = setup.tree.parent().unwrap().to_path_buf();
    let base = setup
        .tree
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    // Two interrupted moves in a row: the retry cannot tell which one the
    // missing tree belongs to, so it refuses and names both.
    for stamp in ["20261230-120000", "20261230-130000"] {
        let moved = parent.join(format!("{base}.fresh-moved.{stamp}.agent-branch"));
        std::fs::create_dir_all(&moved).expect("plant moved folder");
        git(
            &setup.repo,
            &[
                "worktree",
                "add",
                moved.to_str().unwrap(),
                "-b",
                &format!("plant-{stamp}"),
            ],
        );
    }
    std::fs::remove_dir_all(&setup.tree).expect("remove tree");
    git(&setup.repo, &["worktree", "prune"]);
    let fixture = fixture_for(&setup, None);
    let audit = AuditSink::default();
    let error = run_reset(&fixture, &RealGit, &RealFs, &audit, true, true, None)
        .expect_err("ambiguous recovery refuses");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("fresh_reset_move_ambiguous".to_owned())),
        "the refusal names its reason: {error:?}"
    );
    assert!(
        error.message.contains("2 moved folders"),
        "the refusal counts them: {}",
        error.message
    );
    assert!(
        audit.events.lock().unwrap().is_empty(),
        "no audit on refusal"
    );
}

#[test]
fn missing_tree_without_a_moved_folder_keeps_the_old_error() {
    let setup = dirty_setup();
    std::fs::remove_dir_all(&setup.tree).expect("remove tree");
    git(&setup.repo, &["worktree", "prune"]);
    let fixture = fixture_for(&setup, None);
    let audit = AuditSink::default();
    let error = run_reset(&fixture, &RealGit, &RealFs, &audit, true, true, None)
        .expect_err("missing tree errors");
    assert_eq!(error.code, ErrorCode::IntegrityFailure);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(
            "fresh_reset_worktree_unresolvable".to_owned()
        )),
        "the old reason is kept: {error:?}"
    );
    assert!(audit.events.lock().unwrap().is_empty(), "no audit");
}

fn fresh_branches(repo: &Path) -> Vec<String> {
    let output = Command::new("git")
        .args([
            "for-each-ref",
            "--format=%(refname)",
            "refs/heads/wefton/fresh",
        ])
        .current_dir(repo)
        .output()
        .expect("list fresh branches");
    assert!(output.status.success(), "list fresh branches");
    String::from_utf8(output.stdout)
        .expect("fresh branches are text")
        .lines()
        .map(str::to_owned)
        .collect()
}

#[test]
fn audit_failure_names_both_places_and_next_fresh_moves_again() {
    let (setup, _old_tip) = unmerged_setup();
    let fixture = fixture_for(&setup, None);
    let audit = AuditSink::default();
    audit.fail_appends.store(true, Ordering::SeqCst);
    let error = run_reset(&fixture, &RealGit, &RealFs, &audit, true, true, None)
        .expect_err("audit failure");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("fresh_reset_audit_unrecorded".into())),
    );
    let JsonValue::String(moved) = error.details.get("movedTo").expect("movedTo") else {
        panic!("movedTo is a string: {error:?}");
    };
    assert!(
        error.message.contains(moved),
        "the error names the moved folder: {}",
        error.message
    );
    // Both stand: the moved folder holds the old work, the new tree is fresh.
    assert!(
        moved_holds(moved, "feature.txt", "sentinel-feature-content"),
        "the moved folder holds the committed work"
    );
    assert_eq!(
        text_of(&setup.tree, &["rev-parse", "HEAD"]),
        text_of(&setup.repo, &["rev-parse", "main"]),
        "the new tree is fresh at main"
    );
    audit.fail_appends.store(false, Ordering::SeqCst);
    let again = run_reset(&fixture, &RealGit, &RealFs, &audit, true, true, None)
        .expect("the next turn preserves the new tree too");
    assert!(again.moved_to.is_some());
    assert_eq!(moved_siblings(&setup.tree).len(), 2);
    assert_eq!(audit.events.lock().unwrap().len(), 1);
}

#[test]
fn fresh_reset_keeps_moving_when_numbered_names_run_out() {
    let setup = setup("agent-branch");
    let main_tip = text_of(&setup.repo, &["rev-parse", "main"]);
    let short = main_tip.get(..12).unwrap_or(&main_tip);
    let base = format!("wefton/fresh/agent_1-{short}");
    for attempt in 0..100u32 {
        let name = if attempt == 0 {
            base.clone()
        } else {
            format!("{base}-{attempt}")
        };
        git(
            &setup.repo,
            &["update-ref", &format!("refs/heads/{name}"), &main_tip],
        );
    }
    let fixture = fixture_for(&setup, None);
    let (git, fs, audit) = (RealGit, RealFs, AuditSink::default());
    for _ in 0..3 {
        let outcome =
            run_reset(&fixture, &git, &fs, &audit, true, true, None).expect("fresh reset");
        assert!(outcome.moved_to.is_some());
        assert_ne!(outcome.old_branch, outcome.new_branch);
        assert_eq!(text_of(&setup.tree, &["rev-parse", "HEAD"]), main_tip);
    }
    assert_eq!(fresh_branches(&setup.repo).len(), 103);
    assert_eq!(moved_siblings(&setup.tree).len(), 3);
    assert_eq!(audit.events.lock().unwrap().len(), 3);
}

/// R8 fresh reset: the project record names a linked worktree, and the reset runs its git
/// through the real runner: the seat verifies against the record.
#[test]
fn fresh_reset_with_a_linked_worktree_project_record() {
    let setup = setup("agent-branch");
    let project = setup.repo.parent().unwrap().join("project-linked");
    git(
        &setup.repo,
        &[
            "worktree",
            "add",
            project.to_str().unwrap(),
            "-b",
            "project-branch",
        ],
    );
    let mut fixture = fixture_for(&setup, Some(project));
    // The row the person's open would have stored for this linked worktree.
    let common = setup.repo.join(".git").canonicalize().unwrap();
    let (dev, ino) = wefton_foundation::git_repo::VerifiedGitFolder::file_id(&common).unwrap();
    fixture.verified = Some(wefton_foundation::git_repo::VerifiedGitFolder::new(
        common, dev, ino,
    ));
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&setup.repo).unwrap();
    let audit = AuditSink::default();
    let git = wefton_process::worktree_git::GitRunAdapter;
    let outcome = run_reset(&fixture, &git, &fs, &audit, true, true, None).expect("reset");
    assert!(outcome.reset, "a Fresh turn resets");
    assert!(
        outcome
            .new_branch
            .as_deref()
            .unwrap_or("")
            .starts_with("wefton/fresh/"),
        "fresh branch shape"
    );
    let moved = outcome.moved_to.clone().expect("moved folder");
    assert!(
        Path::new(&moved).exists(),
        "the moved folder stands: {moved}"
    );
}

#[test]
fn fresh_reset_uses_configured_non_main_branch() {
    let setup = setup("agent-branch");
    git(&setup.repo, &["branch", "-m", "main", "release/2.x"]);
    write(&setup.repo.join("release.txt"), "release-2x-tip\n");
    git(&setup.repo, &["add", "release.txt"]);
    git(&setup.repo, &["commit", "-m", "advance release/2.x"]);
    let release_tip = text_of(&setup.repo, &["rev-parse", "refs/heads/release/2.x"]);

    let mut fixture = fixture_for(&setup, None);
    fixture.main_ref = Some("refs/heads/release/2.x".to_owned());
    let (git_port, fs, audit) = (RealGit, RealFs, AuditSink::default());
    let outcome = run_reset(&fixture, &git_port, &fs, &audit, true, true, None)
        .expect("reset onto configured release/2.x");
    assert!(outcome.reset, "a Fresh turn resets");
    assert_eq!(
        text_of(&setup.tree, &["rev-parse", "HEAD"]),
        release_tip,
        "new worktree starts at refs/heads/release/2.x tip"
    );
}

#[test]
fn fresh_reset_refuses_when_configured_main_branch_missing() {
    let setup = setup("agent-branch");
    let before_head = text_of(&setup.tree, &["rev-parse", "HEAD"]);
    let before_branch = text_of(&setup.tree, &["rev-parse", "--abbrev-ref", "HEAD"]);

    let mut fixture = fixture_for(&setup, None);
    fixture.main_ref = Some("refs/heads/missing-main".to_owned());
    let (git_port, fs, audit) = (RealGit, RealFs, AuditSink::default());
    let error = run_reset(&fixture, &git_port, &fs, &audit, true, true, None)
        .expect_err("missing configured main branch must refuse");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("main_branch_missing".to_owned())),
        "details must carry main_branch_missing: {error:?}"
    );
    assert!(
        error.message.contains("missing-main")
            && error.message.contains("wefton project set-main-branch"),
        "error message must name branch and repair command: {}",
        error.message
    );
    assert_eq!(text_of(&setup.tree, &["rev-parse", "HEAD"]), before_head);
    assert_eq!(
        text_of(&setup.tree, &["rev-parse", "--abbrev-ref", "HEAD"]),
        before_branch
    );
    assert!(moved_siblings(&setup.tree).is_empty(), "nothing moved");
    assert!(
        audit.events.lock().unwrap().is_empty(),
        "no audit event on refusal"
    );
}

// `fresh` never loses uncommitted work.
// The whole folder moves; every error after the move still leaves the work
// behind in the moved folder, named in the answer and in the audit.
#[test]
fn break_dirty_tracked_work_survives_beside_a_main_tracked_ignored_file() {
    let setup = setup("agent-branch");
    write(&setup.tree.join("initial.txt"), "dirty");
    write(&setup.tree.join(".gitignore"), "local.txt\n");
    git(&setup.tree, &["add", ".gitignore"]);
    git(&setup.tree, &["commit", "-m", "ignore local"]);
    write(&setup.tree.join("local.txt"), "sentinel-local-work");
    write(&setup.repo.join("local.txt"), "main-version");
    git(&setup.repo, &["add", "local.txt"]);
    git(&setup.repo, &["commit", "-m", "track local on main"]);
    let fixture = fixture_for(&setup, None);
    let (git, fs, audit) = (RealGit, RealFs, AuditSink::default());
    let outcome = run_reset(&fixture, &git, &fs, &audit, true, true, None).expect("reset moves");
    let moved = outcome.moved_to.clone().expect("moved folder");
    assert!(
        moved_holds(&moved, "initial.txt", "dirty"),
        "the moved folder holds the tracked work"
    );
    assert!(
        moved_holds(&moved, "local.txt", "sentinel-local-work"),
        "the moved folder holds the ignored work"
    );
    assert_eq!(
        std::fs::read_to_string(setup.tree.join("local.txt")).unwrap(),
        "main-version",
        "the new tree takes main's version"
    );
}

#[test]
fn break_second_fresh_on_a_dirty_fresh_branch_moves_aside_again() {
    let setup = setup("agent-branch");
    let fixture = fixture_for(&setup, None);
    let (git, fs, audit) = (RealGit, RealFs, AuditSink::default());
    let first = run_reset(&fixture, &git, &fs, &audit, true, true, None).expect("first fresh");
    assert!(first.reset, "a Fresh turn resets");
    assert!(first.moved_to.is_some(), "the first fresh moves aside");
    write(&setup.tree.join("initial.txt"), "dirty-second");
    let second =
        run_reset(&fixture, &git, &fs, &audit, true, true, None).expect("second fresh moves");
    assert!(second.reset, "fresh resets with uncommitted work");
    let moved = second.moved_to.clone().expect("second moved folder");
    assert_ne!(
        first.moved_to.as_deref(),
        Some(moved.as_str()),
        "each fresh turn moves aside under its own name"
    );
    assert!(
        moved_holds(&moved, "initial.txt", "dirty-second"),
        "the second moved folder holds the new work"
    );
    assert_eq!(moved_siblings(&setup.tree).len(), 2, "two moved folders");
    assert_eq!(
        audit.events.lock().unwrap().len(),
        2,
        "both mutating resets are audited"
    );
}

#[test]
fn break_moved_work_survives_a_failed_audit_append() {
    let setup = setup("agent-branch");
    write(&setup.tree.join("initial.txt"), "dirty");
    let fixture = fixture_for(&setup, None);
    let (git, fs, audit) = (RealGit, RealFs, AuditSink::default());
    audit.fail_appends.store(true, Ordering::SeqCst);
    let error =
        run_reset(&fixture, &git, &fs, &audit, true, true, None).expect_err("audit failure errors");
    let JsonValue::String(moved) = error.details.get("movedTo").expect("movedTo") else {
        panic!("movedTo is a string: {error:?}");
    };
    assert!(
        moved_holds(moved, "initial.txt", "dirty"),
        "a failed audit must not lose the moved work: {error:?}",
    );
}

/// A concurrent writer lands during the move itself: the write goes to
/// whichever place holds the tree at that moment, and must stand in the
/// moved folder at the end, never vanish.
struct InjectMoveGit {
    tree: PathBuf,
}

impl GitRunPort for InjectMoveGit {
    fn run_git(
        &self,
        cwd: &Path,
        args: &[String],
        env: &ChildEnvironment,
        input: Option<&[u8]>,
        repo: &wefton_foundation::git_repo::GitRepo,
    ) -> R<GitRunOutput> {
        let words: Vec<&str> = args.iter().map(String::as_str).collect();
        if let ["worktree", "add", ..] = words.as_slice() {
            // The move is done: the writer still has the old folder open and
            // writes into the moved one.
            let siblings = moved_siblings(&self.tree);
            assert_eq!(siblings.len(), 1, "one moved folder stands");
            std::fs::write(siblings[0].join("initial.txt"), "injected-during-move")
                .expect("inject");
        }
        RealGit.run_git(cwd, args, env, input, repo)
    }
}

#[test]
fn break_tracked_change_during_the_move_is_not_lost() {
    let setup = setup("agent-branch");
    write(&setup.tree.join("initial.txt"), "dirty");
    let fixture = fixture_for(&setup, None);
    let fs = RealFs;
    let audit = AuditSink::default();
    let git = InjectMoveGit {
        tree: setup.tree.clone(),
    };
    let outcome = run_reset(&fixture, &git, &fs, &audit, true, true, None).expect("reset moves");
    let moved = outcome.moved_to.clone().expect("moved folder");
    assert!(
        moved_holds(&moved, "initial.txt", "injected-during-move"),
        "the change written during the move stands in the moved folder"
    );
    assert_eq!(
        std::fs::read_to_string(setup.tree.join("initial.txt")).unwrap(),
        "sentinel-initial-content",
        "the new tree is fresh at main"
    );
}

// Every step of the fresh reset killed once. A kill before
// the move leaves the tree untouched with no moved folder and no audit; a
// kill after it leaves the moved folder behind, named in the answer and in
// the audit, with the work in the moved folder.
struct KillGit {
    inner: RealGit,
    command: &'static str,
    arg: Option<&'static str>,
}

impl GitRunPort for KillGit {
    fn run_git(
        &self,
        cwd: &Path,
        args: &[String],
        env: &ChildEnvironment,
        input: Option<&[u8]>,
        repo: &wefton_foundation::git_repo::GitRepo,
    ) -> R<GitRunOutput> {
        if args.iter().any(|arg| arg == self.command)
            && self
                .arg
                .is_none_or(|want| args.iter().any(|arg| arg == want))
        {
            return Err(io_error(
                "spawn git",
                format!("injected {} failure", self.command),
            ));
        }
        self.inner.run_git(cwd, args, env, input, repo)
    }
}

fn killed_before_the_move_loses_nothing(command: &'static str, arg: Option<&'static str>) {
    let setup = dirty_setup();
    let head_before = text_of(&setup.tree, &["rev-parse", "HEAD"]);
    let fixture = fixture_for(&setup, None);
    let git = KillGit {
        inner: RealGit,
        command,
        arg,
    };
    let audit = AuditSink::default();
    run_reset(&fixture, &git, &RealFs, &audit, true, true, None)
        .expect_err(&format!("killed {command} errors"));
    assert_eq!(
        text_of(&setup.tree, &["rev-parse", "HEAD"]),
        head_before,
        "a kill before the move leaves the commit ({command})"
    );
    assert!(
        tree_holds_dirt(&setup.tree),
        "a kill before the move leaves the tree untouched ({command})"
    );
    assert!(
        moved_siblings(&setup.tree).is_empty(),
        "no moved folder before the move ({command})"
    );
    assert!(
        audit.events.lock().unwrap().is_empty(),
        "no audit before the move ({command})"
    );
}

#[test]
fn leaselife_r4_killed_readonly_steps_leave_the_tree_untouched() {
    for (command, arg) in [
        ("status", None),
        ("symbolic-ref", None),
        ("rev-parse", None),
    ] {
        killed_before_the_move_loses_nothing(command, arg);
    }
}

#[test]
fn leaselife_r4_killed_worktree_list_leaves_the_tree_untouched() {
    killed_before_the_move_loses_nothing("worktree", Some("list"));
}

#[test]
fn leaselife_r4_killed_move_refuses_with_nothing_changed() {
    killed_before_the_move_loses_nothing("worktree", Some("move"));
}

fn killed_after_the_move_names_the_moved_folder(command: &'static str, arg: Option<&'static str>) {
    let setup = dirty_setup();
    let fixture = fixture_for(&setup, None);
    let git = KillGit {
        inner: RealGit,
        command,
        arg,
    };
    let audit = AuditSink::default();
    let error = run_reset(&fixture, &git, &RealFs, &audit, true, true, None)
        .expect_err(&format!("killed {command} errors"));
    let siblings = moved_siblings(&setup.tree);
    assert_eq!(
        siblings.len(),
        1,
        "a kill after the move leaves the moved folder ({command}): {siblings:?}"
    );
    let moved = siblings[0].to_str().unwrap().to_owned();
    assert!(
        error.message.contains(&moved)
            || error.details.get("movedTo") == Some(&JsonValue::String(moved.clone())),
        "the answer names the moved folder ({command}): {error:?}",
    );
    assert!(
        moved_holds(&moved, "initial.txt", "dirty"),
        "the moved folder holds the tracked work ({command})"
    );
    assert!(
        moved_holds(&moved, "notes.txt", "sentinel-untracked"),
        "the moved folder holds the untracked work ({command})"
    );
}

#[test]
fn leaselife_r4_killed_fresh_branch_names_the_moved_folder() {
    // The fresh-branch naming runs after the move: killing it leaves the
    // moved folder behind, named in the answer, and the retry completes.
    // (A killed `worktree add` is moved back instead; the add tests pin it.)
    killed_after_the_move_names_the_moved_folder("check-ref-format", None);
}

/// A writer that never stops: on every git call one more file lands in
/// whichever place holds the tree. Bounded: at most ten injections, then
/// the writer rests and the reset runs through.
struct PersistentWriterGit {
    tree: PathBuf,
    writes: AtomicUsize,
}

impl GitRunPort for PersistentWriterGit {
    fn run_git(
        &self,
        cwd: &Path,
        args: &[String],
        env: &ChildEnvironment,
        input: Option<&[u8]>,
        repo: &wefton_foundation::git_repo::GitRepo,
    ) -> R<GitRunOutput> {
        let n = self.writes.fetch_add(1, Ordering::SeqCst) + 1;
        if n <= 10 {
            let dir = if self.tree.exists() {
                self.tree.clone()
            } else {
                moved_siblings(&self.tree)
                    .last()
                    .cloned()
                    .unwrap_or_else(|| self.tree.clone())
            };
            let _ = std::fs::write(dir.join(format!("race-{n}.txt")), format!("race-{n}"));
        }
        RealGit.run_git(cwd, args, env, input, repo)
    }
}

#[test]
fn leaselife_r4_persistent_writer_loses_nothing() {
    let setup = dirty_setup();
    let fixture = fixture_for(&setup, None);
    let audit = AuditSink::default();
    let git = PersistentWriterGit {
        tree: setup.tree.clone(),
        writes: AtomicUsize::new(0),
    };
    let outcome =
        run_reset(&fixture, &git, &RealFs, &audit, true, true, None).expect("reset moves");
    let moved = outcome.moved_to.clone().expect("moved folder");
    for n in 1..=10u32 {
        assert!(
            moved_holds(&moved, &format!("race-{n}.txt"), &format!("race-{n}")),
            "the write from git call {n} stands in the moved folder"
        );
    }
    assert!(
        moved_holds(&moved, "initial.txt", "dirty"),
        "the original work stands in the moved folder"
    );
    assert_eq!(
        text_of(&setup.tree, &["rev-parse", "HEAD"]),
        text_of(&setup.repo, &["rev-parse", "main"]),
        "the new tree is fresh at main"
    );
}

/// A concurrent writer lands while the new worktree is added: the tree has
/// moved aside already, so the writer still has the old folder open and its
/// work must stand in the moved folder, never vanish.
struct ReviewLateGit {
    tree: PathBuf,
}

impl GitRunPort for ReviewLateGit {
    fn run_git(
        &self,
        cwd: &Path,
        args: &[String],
        env: &ChildEnvironment,
        input: Option<&[u8]>,
        repo: &wefton_foundation::git_repo::GitRepo,
    ) -> R<GitRunOutput> {
        let words: Vec<&str> = args.iter().map(String::as_str).collect();
        if let ["worktree", "add", ..] = words.as_slice() {
            let siblings = moved_siblings(&self.tree);
            assert_eq!(siblings.len(), 1, "one moved folder stands");
            std::fs::write(siblings[0].join("initial.txt"), "injected-during-keep")
                .expect("inject");
        }
        RealGit.run_git(cwd, args, env, input, repo)
    }
}

#[test]
fn rv3_write_during_update_ref() {
    let setup = setup("agent-branch");
    write(&setup.tree.join("initial.txt"), "dirty");
    let fixture = fixture_for(&setup, None);
    let fs = RealFs;
    let audit = AuditSink::default();
    let git = ReviewLateGit {
        tree: setup.tree.clone(),
    };
    let outcome = run_reset(&fixture, &git, &fs, &audit, true, true, None).expect("reset moves");
    let moved = outcome.moved_to.clone().expect("moved folder");
    assert!(
        moved_holds(&moved, "initial.txt", "injected-during-keep"),
        "the change written during the reset is lost: moved={moved} tree={:?}",
        std::fs::read_to_string(setup.tree.join("initial.txt")).unwrap_or_default(),
    );
}

#[test]
fn detached_head_moves_aside_like_any_other() {
    // Nothing is recorded under a branch name any more, so a detached HEAD
    // needs no refusal: the whole folder moves with it.
    let setup = setup("agent-branch");
    git(&setup.tree, &["checkout", "--detach", "HEAD"]);
    write(&setup.tree.join("initial.txt"), "dirty-detached");
    let fixture = fixture_for(&setup, None);
    let (git, fs, audit) = (RealGit, RealFs, AuditSink::default());
    let outcome = run_reset(&fixture, &git, &fs, &audit, true, true, None).expect("reset moves");
    let moved = outcome.moved_to.clone().expect("moved folder");
    assert!(
        moved_holds(&moved, "initial.txt", "dirty-detached"),
        "the moved folder holds the detached work"
    );
    assert_eq!(
        text_of(&setup.tree, &["rev-parse", "HEAD"]),
        text_of(&setup.repo, &["rev-parse", "main"]),
        "the new tree is fresh at main"
    );
    assert!(
        outcome
            .old_branch
            .as_deref()
            .unwrap_or("")
            .starts_with("detached@"),
        "the answer labels the detached HEAD: {:?}",
        outcome.old_branch
    );
}

#[test]
fn fence_lost_after_the_move_names_the_moved_folder() {
    let setup = dirty_setup();
    let fixture = fixture_for(&setup, None);
    let fs = RealFs;
    let audit = AuditSink::default();
    let env = ChildEnvironment::new();
    let held = wefton_foundation::redact::held_value_registry();
    let calls = AtomicUsize::new(0);
    let fence = || {
        calls.fetch_add(1, Ordering::SeqCst);
        if calls.load(Ordering::SeqCst) <= 3 {
            Ok(())
        } else {
            Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "agent lifecycle lock was lost; later effects were fenced".to_owned(),
                details: BTreeMap::from([(
                    "reason".to_owned(),
                    JsonValue::String("agent_lock_lost".to_owned()),
                )]),
            })
        }
    };
    let inputs = FreshResetInputs {
        project_store: &audit.plans,
        agents: &fixture,
        projects: &fixture,
        git: &RealGit,
        env: &env,
        filesystem: &fs,
        audit: &audit,
        held: &held,
        fence: &fence,
        reopen_command: None,
        now: std::time::SystemTime::now(),
    };
    let request = FreshResetRequest {
        agent_id: &fixture.agent_id,
        project_id: &fixture.project_id,
        actor: "human:tester",
        session_id: "s1",
        fresh: true,
        context: None,
    };
    // Three fence checks pass (entry, plan, move); the fourth, after the move,
    // is lost: the error names the moved folder and the retry completes.
    let error = reset_agent_worktree_for_fresh(&inputs, &request).expect_err("fenced after move");
    let JsonValue::String(moved) = error.details.get("movedTo").expect("movedTo") else {
        panic!("movedTo is a string: {error:?}");
    };
    assert!(
        moved_holds(moved, "initial.txt", "dirty"),
        "the moved folder holds the work"
    );
    assert!(!setup.tree.exists(), "the old place is empty");
    let done = run_reset(&fixture, &RealGit, &RealFs, &audit, true, true, None)
        .expect("the retry completes the reset");
    assert!(done.reset);
    assert_eq!(done.moved_to.as_deref(), Some(moved.as_str()));
}

#[test]
fn rv3_staged_only_version() {
    let setup = setup("agent-branch");
    write(&setup.tree.join("initial.txt"), "unique-staged-version");
    git(&setup.tree, &["add", "initial.txt"]);
    write(&setup.tree.join("initial.txt"), "new-worktree-version");
    let fixture = fixture_for(&setup, None);
    let outcome = run_reset(
        &fixture,
        &RealGit,
        &RealFs,
        &AuditSink::default(),
        true,
        true,
        None,
    )
    .expect("reset moves");
    let moved = outcome.moved_to.clone().expect("moved folder");
    // The staged version A and the worktree version B both stand in the
    // moved folder: the index moved with it, untouched.
    assert_eq!(
        text_of(Path::new(&moved), &["show", ":initial.txt"]),
        "unique-staged-version",
        "the moved index keeps the staged version",
    );
    assert_eq!(
        std::fs::read_to_string(Path::new(&moved).join("initial.txt")).unwrap(),
        "new-worktree-version",
        "the moved folder keeps the worktree version",
    );
    assert_eq!(
        std::fs::read_to_string(setup.tree.join("initial.txt")).unwrap(),
        "sentinel-initial-content",
        "the new tree has main's content",
    );
}

#[test]
fn leaselife_r5_fresh_moves_even_an_ignored_only_tree() {
    let setup = setup("agent-branch");
    let fixture = fixture_for(&setup, None);
    let audit = AuditSink::default();
    let reset = || run_reset(&fixture, &RealGit, &RealFs, &audit, true, true, None).unwrap();
    reset();
    write(&setup.repo.join(".git/info/exclude"), "local.txt\n");
    write(&setup.tree.join("local.txt"), "ignored");
    assert!(text_of(&setup.tree, &["status", "--porcelain"]).is_empty());
    let moved = reset().moved_to.expect("ignored files move too");
    assert!(moved_holds(&moved, "local.txt", "ignored"));
    assert!(!setup.tree.join("local.txt").exists());
}

#[test]
fn leaselife_r5_fresh_recovers_rename_before_git_registration() {
    enum MoveFault {
        MountBusy,
        Interrupted,
    }
    impl GitRunPort for MoveFault {
        fn run_git(
            &self,
            cwd: &Path,
            args: &[String],
            env: &ChildEnvironment,
            input: Option<&[u8]>,
            repo: &wefton_foundation::git_repo::GitRepo,
        ) -> R<GitRunOutput> {
            if let [cmd, op, old, new] = args
                && cmd == "worktree"
                && op == "move"
            {
                if matches!(self, Self::MountBusy) {
                    return Ok(GitRunOutput {
                        exit_code: 128,
                        stdout: vec![],
                        stderr: b"fatal: failed to move: Device or resource busy".to_vec(),
                    });
                }
                std::fs::rename(old, new).unwrap();
                panic!("stop before Git updates registration");
            }
            RealGit.run_git(cwd, args, env, input, repo)
        }
    }
    let setup = setup("agent-branch");
    let mut fixture = fixture_for(&setup, None);
    let common = setup.repo.join(".git").canonicalize().unwrap();
    let (dev, ino) = wefton_foundation::git_repo::VerifiedGitFolder::file_id(&common).unwrap();
    fixture.verified = Some(wefton_foundation::git_repo::VerifiedGitFolder::new(
        common, dev, ino,
    ));
    let audit = AuditSink::default();
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&setup.repo).unwrap();
    let reset =
        |git: &dyn GitRunPort| run_reset(&fixture, git, &fs, &audit, true, true, None).unwrap();
    // Exercise the confined move even on hosts without a mount namespace.
    let earlier = reset(&MoveFault::MountBusy).moved_to.unwrap();
    assert!(Path::new(&earlier).join("initial.txt").exists());
    write(&setup.tree.join("initial.txt"), "only staged");
    git(&setup.tree, &["add", "initial.txt"]);
    write(&setup.tree.join("initial.txt"), "later");
    assert!(
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| reset(
            &MoveFault::Interrupted
        )))
        .is_err()
    );
    assert!(!setup.tree.exists());
    // Confined repair sees the forward pointer read-only. The registration
    // must be checked even if Git reports a failed redundant rewrite.
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::PermissionsExt;
        let moved = moved_siblings(&setup.tree)
            .into_iter()
            .find(|p| p != Path::new(&earlier))
            .unwrap();
        std::fs::set_permissions(moved.join(".git"), std::fs::Permissions::from_mode(0o444))
            .unwrap();
    }
    let moved = reset(&wefton_process::worktree_git::GitRunAdapter)
        .moved_to
        .unwrap();
    assert_ne!(moved, earlier);
    assert!(audit.plans.snapshot().is_empty());
    assert!(moved_holds(&moved, "initial.txt", "later"));
    assert_eq!(
        text_of(Path::new(&moved), &["show", ":initial.txt"]),
        "only staged"
    );
    assert!(git(&setup.repo, &["worktree", "list", "--porcelain"]).contains(&moved));
    assert!(setup.tree.join("initial.txt").exists());
}

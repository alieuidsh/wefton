use std::collections::BTreeMap;
use std::io::{self, Cursor};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use wefton_cli::cli_output::Language;
use wefton_cli::cli_version_status::{
    GitIdentity, SourceArchive, StatusCounts, VersionInfo, probe_archive, probe_git,
    render_version, status, version,
};
use wefton_contracts::activity_event::ProcessActivitySample;
use wefton_contracts::platform_records::PlatformDeadline;
use wefton_contracts::platform_records::PlatformScope;
use wefton_contracts::platform_tree_records::{
    AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism, TreeCloseRequest, TreeCloseResult,
    TreeCloseStatus, TreeLivenessRequest, TreeLivenessResult,
};
use wefton_execution_ports::process::{ChildExit, ChildHandle, ProcessPort, ProcessSpawnRequest};
use wefton_feature_ports::plugins::{ManifestEntry, PluginService, ProbeReport};
use wefton_feature_ports::projects::{
    EnvironmentSelection, ProjectRecord, ProjectSandbox, ProjectService, SandboxMutation,
    SandboxSetRequest, WorktreeRecord,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::filesystem::{
    EntryIdentity, EntryKind, FilesystemBoundary, LeaseOptions, OwnedEntry, PinnedEntry,
};

type Res<T> = Result<T, WeftonError>;

const ROOT: &str = "C:/Repo/wefton";
const TOPLEVEL: &str = "rev-parse --show-toplevel";
const DESCRIBE: &str = "describe --tags --always --dirty";
const SHORT: &str = "rev-parse --short HEAD";
const NOTE: &str = "version only (not a git checkout, no archive info)";
const ARCHIVE_WITH_TAG: &str =
    "0123456789abcdef0123456789abcdef01234567|HEAD -> main, tag: v2.3.4|2026-10-24";
const ARCHIVE_NO_TAG: &str = "0123456789abcdef0123456789abcdef01234567|HEAD -> main|2026-10-24";
const VERSION_ONLY_JSON: &str = "{\n  \"version\": \"0.1.0\",\n  \"note\": \"version only (not a git checkout, no archive info)\",\n  \"browser\": {\n    \"builtIn\": false,\n    \"engine\": null\n  },\n  \"listSequence\": null\n}";
const NO_BROWSER: &str = "; browser not built in";

fn io_error(message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: message.to_string(),
        details: BTreeMap::new(),
    }
}

fn unused<T>() -> Res<T> {
    Err(io_error("not used by version or status"))
}

fn assert_usage_error(err: &WeftonError) {
    assert_eq!(err.code, ErrorCode::InvalidInput);
    let reason = JsonValue::String("usage_error".to_string());
    assert_eq!(err.details.get("reason"), Some(&reason));
}

fn git_identity() -> GitIdentity {
    GitIdentity {
        describe: "v0.1.0-0-g1234567".to_string(),
        commit: "1234567".to_string(),
    }
}

fn git_info() -> VersionInfo {
    VersionInfo {
        version: "0.1.0".to_string(),
        git: Some(git_identity()),
        source_archive: None,
        note: None,
        browser: None,
        list_sequence: None,
    }
}

fn version_only() -> VersionInfo {
    VersionInfo {
        version: "0.1.0".to_string(),
        git: None,
        source_archive: None,
        note: Some(NOTE.to_string()),
        browser: None,
        list_sequence: None,
    }
}

fn engine_info() -> VersionInfo {
    VersionInfo {
        version: "0.1.0".to_string(),
        git: None,
        source_archive: None,
        note: Some(NOTE.to_string()),
        browser: Some("obscura 0.2.9 (built in)".to_string()),
        list_sequence: Some(4),
    }
}

fn text(info: &VersionInfo) -> String {
    render_version(info, false, Language::En).expect("text form")
}

fn json(info: &VersionInfo) -> String {
    render_version(info, true, Language::En).expect("json form")
}

fn ver(argv: &[&str], files: &FakeFiles, process: &FakeProcess) -> Res<VersionInfo> {
    let words: Vec<String> = argv.iter().map(|word| word.to_string()).collect();
    version(
        &words,
        "0.1.0",
        Path::new(ROOT),
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
        files,
        process,
    )
}

fn ver_plain(argv: &[&str]) -> Res<VersionInfo> {
    ver(argv, &FakeFiles::absent(), &FakeProcess::new(&[]))
}

struct Spawn {
    argv: Vec<String>,
    cwd: PathBuf,
    remaining_ms: u64,
    environment: BTreeMap<String, String>,
}

struct FakeProcess {
    answers: BTreeMap<String, String>,
    spawns: Mutex<Vec<Spawn>>,
    close_unconfirmed: bool,
}

impl FakeProcess {
    fn new(answers: &[(&str, &str)]) -> Self {
        Self {
            answers: answers
                .iter()
                .map(|(argv, text)| (argv.to_string(), text.to_string()))
                .collect(),
            spawns: Mutex::new(Vec::new()),
            close_unconfirmed: false,
        }
    }
}

fn git_checkout(toplevel: &str) -> FakeProcess {
    let toplevel_line = format!("{toplevel}\n");
    FakeProcess::new(&[
        (TOPLEVEL, toplevel_line.as_str()),
        (DESCRIBE, "v0.1.0-0-g1234567\n"),
        (SHORT, "1234567\n"),
    ])
}

fn tree_identity() -> ProcessTreeIdentity {
    ProcessTreeIdentity {
        interface_revision: String::new(),
        schema_version: 0,
        request_id: String::new(),
        scope: PlatformScope {
            os: String::new(),
            user_identity: String::new(),
            data_dir_identity: String::new(),
            project_id: None,
        },
        reason_code: String::new(),
        tree_id: String::new(),
        work_identity_ref: String::new(),
        owner_epoch: 0,
        boot_identity: String::new(),
        root_pid: 0,
        root_start_identity: String::new(),
        supervision_ref: String::new(),
        supervision_mechanism: SupervisionMechanism::Job,
        assignment_status: AssignmentStatus::NotApplicable,
        mechanism_evidence_ref: String::new(),
        lifecycle_claim_ref: String::new(),
        backend_invocation_id: String::new(),
        launch_version_ref: String::new(),
        created_at: SystemTime::UNIX_EPOCH,
        last_verified_at: SystemTime::UNIX_EPOCH,
    }
}

impl ProcessPort for FakeProcess {
    fn git_runner(&self) -> &dyn wefton_execution_ports::process::GitRunPort {
        &crate::plain_git::PlainGit
    }

    fn wait_exit(
        &self,
        _tree: &ProcessTreeIdentity,
        _deadline: &PlatformDeadline,
    ) -> Res<Option<ChildExit>> {
        Ok(Some(ChildExit {
            exit_code: Some(0),
            signal: None,
        }))
    }

    fn spawn_detached(&self, _request: &ProcessSpawnRequest) -> Res<ProcessTreeIdentity> {
        unused()
    }

    fn spawn(&self, request: &ProcessSpawnRequest) -> Res<ChildHandle> {
        self.spawns.lock().unwrap().push(Spawn {
            argv: request.argv.clone(),
            cwd: request.cwd.clone(),
            remaining_ms: request.deadline.remaining_ms,
            environment: request.environment.clone(),
        });
        let Some(text) = self.answers.get(&request.argv.join(" ")) else {
            return Err(io_error("git unavailable"));
        };
        Ok(ChildHandle {
            tree: tree_identity(),
            stdin: Box::new(io::sink()),
            stdout: Box::new(Cursor::new(text.clone().into_bytes())),
            stderr: Box::new(io::empty()),
        })
    }

    fn check_fresh_identity(&self, _: &TreeLivenessRequest) -> Res<TreeLivenessResult> {
        unused()
    }

    fn sample_activity(&self, _: &ProcessTreeIdentity) -> Res<ProcessActivitySample> {
        unused()
    }

    fn close_tree(&self, request: &TreeCloseRequest) -> Res<TreeCloseResult> {
        Ok(TreeCloseResult {
            interface_revision: request.interface_revision.clone(),
            schema_version: request.schema_version,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: request.reason_code.clone(),
            status: if self.close_unconfirmed {
                TreeCloseStatus::CleanupUnconfirmed
            } else {
                TreeCloseStatus::VerifiedDead
            },
            tree_id: request.tree.tree_id.clone(),
            verified_scopes: vec![request.tree.supervision_ref.clone()],
            unconfirmed_scopes: vec![],
            exit_code: Some(0),
            signal: None,
            pending_operation_id: None,
        })
    }
}

struct FakeFiles {
    build_info: Option<Vec<u8>>,
    read_error: bool,
    reads: Arc<Mutex<usize>>,
}

impl FakeFiles {
    fn new(build_info: Option<Vec<u8>>, read_error: bool) -> Self {
        Self {
            build_info,
            read_error,
            reads: Arc::new(Mutex::new(0)),
        }
    }

    fn with_build_info(text: &str) -> Self {
        Self::new(Some(text.as_bytes().to_vec()), false)
    }

    fn absent() -> Self {
        Self::new(None, false)
    }

    fn read_error() -> Self {
        Self::new(None, true)
    }
}

impl FilesystemBoundary for FakeFiles {
    fn new_child_destination(
        &self,
        _relative: &std::path::Path,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::RenameDestination>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "new_child_destination is unsupported here".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }
    fn read_link(&self, _relative: &Path) -> Result<Option<PathBuf>, WeftonError> {
        unused()
    }
    fn create_symlink(
        &self,
        _relative: &Path,
        _target: &Path,
        _directory: bool,
    ) -> Result<(), WeftonError> {
        unused()
    }
    fn remove_link(&self, _relative: &Path) -> Result<(), WeftonError> {
        unused()
    }
    fn remove_tree(&self, _relative: &Path) -> Result<(), WeftonError> {
        unused()
    }
    fn identity(&self) -> EntryIdentity {
        EntryIdentity {
            device: 0,
            inode: 0,
            birth_time: SystemTime::UNIX_EPOCH,
            kind: EntryKind::Directory,
        }
    }

    fn validate_for_launch(&self) -> Res<()> {
        unused()
    }

    fn lease(&self, _: &Path, _: &LeaseOptions) -> Res<Box<dyn PinnedEntry>> {
        unused()
    }

    fn stat(&self, _: &Path) -> Res<Option<EntryIdentity>> {
        unused()
    }

    fn list(&self, _: &Path) -> Res<Vec<PathBuf>> {
        unused()
    }

    fn read(&self, relative: &Path) -> Res<Vec<u8>> {
        *self.reads.lock().unwrap() += 1;
        if self.read_error {
            return Err(io_error("read failed"));
        }
        match &self.build_info {
            Some(bytes) if relative == Path::new("build-info.txt") => Ok(bytes.clone()),
            _ => Err(io_error("no such file")),
        }
    }

    fn create_file(&self, _: &Path, _: &[u8], _: u32) -> Res<Box<dyn OwnedEntry>> {
        unused()
    }

    fn create_directory(&self, _: &Path) -> Res<Box<dyn OwnedEntry>> {
        unused()
    }

    fn acquire_owned(&self, _: &Path, _: &EntryIdentity, _: &str) -> Res<Box<dyn OwnedEntry>> {
        unused()
    }

    fn close(self: Box<Self>) -> Res<()> {
        Ok(())
    }
}

#[derive(Default)]
struct FakeProjects {
    error: Option<WeftonError>,
    calls: Mutex<Vec<&'static str>>,
}

impl ProjectService for FakeProjects {
    fn projects(&self) -> Res<Vec<ProjectRecord>> {
        self.calls.lock().unwrap().push("projects");
        match &self.error {
            Some(error) => Err(error.clone()),
            None => Ok(Vec::new()),
        }
    }

    fn worktrees(&self, _: &str) -> Res<Vec<WorktreeRecord>> {
        self.calls.lock().unwrap().push("worktrees");
        unused()
    }

    fn select_environment(&self, _: &str) -> Res<EnvironmentSelection> {
        self.calls.lock().unwrap().push("select_environment");
        unused()
    }

    fn set_sandbox(
        &self,
        _: &SandboxSetRequest,
        _: Option<&mut SandboxMutation>,
    ) -> Res<ProjectSandbox> {
        self.calls.lock().unwrap().push("set_sandbox");
        unused()
    }

    fn active_worktree_count(&self, _: &str) -> Res<usize> {
        self.calls.lock().unwrap().push("active_worktree_count");
        unused()
    }

    fn open_project(
        &self,
        _: &str,
        _: Option<&str>,
        _: Option<JsonValue>,
        _: &str,
    ) -> Res<ProjectRecord> {
        self.calls.lock().unwrap().push("open_project");
        unused()
    }

    fn get_project(&self, _: &str) -> Res<ProjectRecord> {
        self.calls.lock().unwrap().push("get_project");
        unused()
    }

    fn effective_project_limits(&self, _: &str) -> Res<JsonValue> {
        self.calls.lock().unwrap().push("effective_project_limits");
        unused()
    }
}

#[derive(Default)]
struct FakePlugins {
    entries: usize,
    error: Option<WeftonError>,
    calls: Mutex<Vec<&'static str>>,
}

impl PluginService for FakePlugins {
    fn manifest_inventory(&self) -> Res<Vec<ManifestEntry>> {
        self.calls.lock().unwrap().push("manifest_inventory");
        match &self.error {
            Some(error) => Err(error.clone()),
            None => Ok((0..self.entries)
                .map(|_| ManifestEntry {
                    id: String::new(),
                    state: wefton_contracts::proto_vocab::PluginState::Discovered,
                    path: None,
                    plugin_version: String::new(),
                    digest: String::new(),
                    command: None,
                    serve: false,
                    report_tested_at: None,
                    report_status: None,
                    fixture: false,
                    manifest: wefton_foundation::core_error::JsonValue::Null,
                })
                .collect()),
        }
    }

    fn approve(&self, _: &str) -> Res<ManifestEntry> {
        self.calls.lock().unwrap().push("approve");
        unused()
    }

    fn probe(&self, _: &str) -> Res<ProbeReport> {
        self.calls.lock().unwrap().push("probe");
        unused()
    }
}

#[test]
fn c7_version_git_text_and_json() {
    let info = ver(&[], &FakeFiles::absent(), &git_checkout(ROOT)).expect("git identity");
    assert_eq!(info, git_info());
    assert_eq!(
        text(&info),
        "0.1.0 (v0.1.0-0-g1234567, 1234567); browser not built in"
    );
    assert_eq!(
        json(&info),
        "{\n  \"version\": \"0.1.0\",\n  \"git\": {\n    \"describe\": \"v0.1.0-0-g1234567\",\n    \"commit\": \"1234567\"\n  },\n  \"browser\": {\n    \"builtIn\": false,\n    \"engine\": null\n  },\n  \"listSequence\": null\n}"
    );
}

#[test]
fn c7_version_only_when_git_and_archive_absent() {
    let info = ver_plain(&[]).expect("version only is success");
    assert_eq!(info, version_only());
    assert_eq!(
        text(&info),
        format!("0.1.0; version only (not a git checkout, no archive info){NO_BROWSER}")
    );
    assert_eq!(json(&info), VERSION_ONLY_JSON);
}

#[test]
fn c7_version_names_the_built_in_browser() {
    let info = engine_info();
    assert_eq!(
        text(&info),
        "0.1.0; version only (not a git checkout, no archive info); browser obscura 0.2.9 (built in)"
    );
    assert_eq!(
        json(&info),
        "{\n  \"version\": \"0.1.0\",\n  \"note\": \"version only (not a git checkout, no archive info)\",\n  \"browser\": {\n    \"builtIn\": true,\n    \"engine\": \"obscura 0.2.9 (built in)\"\n  },\n  \"listSequence\": 4\n}"
    );
}

#[test]
fn c7_version_archive_text_with_tag() {
    let files = FakeFiles::with_build_info(ARCHIVE_WITH_TAG);
    let info = ver(&[], &files, &FakeProcess::new(&[])).expect("archive identity");
    let archive = SourceArchive {
        commit: "0123456".to_string(),
        tag: Some("v2.3.4".to_string()),
        date: "2026-10-24".to_string(),
    };
    assert_eq!(info.source_archive, Some(archive));
    assert_eq!(
        text(&info),
        format!("0.1.0 (0123456, v2.3.4, 2026-10-24; from a source archive){NO_BROWSER}")
    );
}

#[test]
fn c7_version_archive_without_tag() {
    let files = FakeFiles::with_build_info(ARCHIVE_NO_TAG);
    let info = ver(&[], &files, &FakeProcess::new(&[])).expect("archive identity");
    let archive = SourceArchive {
        commit: "0123456".to_string(),
        tag: None,
        date: "2026-10-24".to_string(),
    };
    assert_eq!(info.source_archive, Some(archive));
    assert_eq!(
        text(&info),
        format!("0.1.0 (0123456, 2026-10-24; from a source archive){NO_BROWSER}")
    );
    assert_eq!(
        json(&info),
        "{\n  \"version\": \"0.1.0\",\n  \"sourceArchive\": {\n    \"commit\": \"0123456\",\n    \"date\": \"2026-10-24\"\n  },\n  \"browser\": {\n    \"builtIn\": false,\n    \"engine\": null\n  },\n  \"listSequence\": null\n}"
    );
}

#[test]
fn c7_version_archive_json_shape() {
    let files = FakeFiles::with_build_info(ARCHIVE_WITH_TAG);
    let info = ver(&[], &files, &FakeProcess::new(&[])).expect("archive identity");
    assert_eq!(
        json(&info),
        "{\n  \"version\": \"0.1.0\",\n  \"sourceArchive\": {\n    \"commit\": \"0123456\",\n    \"tag\": \"v2.3.4\",\n    \"date\": \"2026-10-24\"\n  },\n  \"browser\": {\n    \"builtIn\": false,\n    \"engine\": null\n  },\n  \"listSequence\": null\n}"
    );
}

#[test]
fn c7_version_unsubstituted_archive_falls_back() {
    let files = FakeFiles::with_build_info("$Format:%H|%D|%cs$\n");
    assert_eq!(probe_archive(&files), Ok(None));
    assert_eq!(ver(&[], &files, &FakeProcess::new(&[])), Ok(version_only()));
}

#[test]
fn c7_version_archive_not_read_when_git_known() {
    let files = FakeFiles::with_build_info(ARCHIVE_WITH_TAG);
    let info = ver(&[], &files, &git_checkout(ROOT)).expect("git identity");
    assert_eq!(*files.reads.lock().unwrap(), 0);
    assert_eq!(info.git, Some(git_identity()));
    assert_eq!(info.source_archive, None);
    assert_eq!(info.note, None);
}

#[test]
fn c7_version_rejects_extra_positional() {
    let err = ver_plain(&["extra-arg"]).expect_err("usage error");
    assert_usage_error(&err);
    assert_eq!(
        err.message,
        "version takes no positional arguments, got: extra-arg"
    );
}

#[test]
fn c7_version_json_flag_is_not_positional() {
    let info = ver_plain(&["--json"]).expect("--json is a flag, not a positional");
    assert_eq!(info, version_only());
    assert_eq!(json(&info), VERSION_ONLY_JSON);
}

#[test]
fn c7_probe_git_foreign_toplevel_is_none() {
    let process = git_checkout("D:/Other/Unrelated");
    assert_eq!(
        probe_git(
            Path::new(ROOT),
            &wefton_foundation::git_repo::GitRepo::wefton_made(),
            &process
        ),
        Ok(None)
    );
}

#[test]
fn c7_probe_git_toplevel_compare_normalized() {
    let process = git_checkout("C:\\Repo\\wefton\\");
    let root = Path::new("c:/repo/wefton");
    assert_eq!(
        probe_git(
            root,
            &wefton_foundation::git_repo::GitRepo::wefton_made(),
            &process
        ),
        Ok(Some(git_identity()))
    );
}

#[test]
fn c7_probe_git_unavailable_is_none_not_error() {
    assert_eq!(
        probe_git(
            Path::new(ROOT),
            &wefton_foundation::git_repo::GitRepo::wefton_made(),
            &FakeProcess::new(&[])
        ),
        Ok(None)
    );
}

#[test]
fn probe_git_unconfirmed_cleanup_is_an_error() {
    let mut process = git_checkout(ROOT);
    process.close_unconfirmed = true;
    let error = probe_git(
        Path::new(ROOT),
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
        &process,
    )
    .expect_err("unconfirmed cleanup must surface");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("cleanup_unconfirmed".to_string()))
    );
}

#[test]
fn c7_probe_git_every_spawn_has_5s_deadline() {
    let process = git_checkout(ROOT);
    assert_eq!(
        probe_git(
            Path::new(ROOT),
            &wefton_foundation::git_repo::GitRepo::wefton_made(),
            &process
        ),
        Ok(Some(git_identity()))
    );
    let spawns = process.spawns.lock().unwrap();
    let words: Vec<String> = spawns.iter().map(|spawn| spawn.argv.join(" ")).collect();
    assert_eq!(words, [TOPLEVEL, DESCRIBE, SHORT]);
    for spawn in spawns.iter() {
        assert_eq!(spawn.remaining_ms, 5000);
        assert_eq!(spawn.cwd.as_path(), Path::new(ROOT));
        assert_eq!(
            spawn.environment,
            BTreeMap::from([("LC_ALL".into(), "C".into())])
        );
    }
}

#[test]
fn c7_probe_archive_absent_is_none() {
    assert_eq!(probe_archive(&FakeFiles::absent()), Ok(None));
}

#[test]
fn c7_probe_archive_bad_commit_length_is_none() {
    let short = "0123456789abcdef0123456789abcdef0123456|HEAD|2026-10-24";
    assert_eq!(probe_archive(&FakeFiles::with_build_info(short)), Ok(None));
}

#[test]
fn c1_status_reads_only() {
    let projects = FakeProjects::default();
    let plugins = FakePlugins {
        entries: 2,
        ..Default::default()
    };
    let expected = StatusCounts {
        data_dir: PathBuf::from("D:/data"),
        projects: 0,
        plugins: 2,
        active_worktrees: 0,
    };
    assert_eq!(
        status(Path::new("D:/data"), &projects, &plugins),
        Ok(expected)
    );
    assert_eq!(*projects.calls.lock().unwrap(), vec!["projects"]);
    assert_eq!(*plugins.calls.lock().unwrap(), vec!["manifest_inventory"]);
}

#[test]
fn c1_status_service_error_propagates() {
    let error = io_error("store read failed");
    let projects = FakeProjects {
        error: Some(error.clone()),
        ..Default::default()
    };
    let result = status(Path::new("D:/data"), &projects, &FakePlugins::default());
    assert_eq!(result, Err(error));
}

#[test]
fn edge_probe_git_unmatched_root_is_none() {
    assert_eq!(
        probe_git(
            Path::new(""),
            &wefton_foundation::git_repo::GitRepo::wefton_made(),
            &git_checkout(ROOT)
        ),
        Ok(None)
    );
    assert_eq!(
        probe_git(
            Path::new("   "),
            &wefton_foundation::git_repo::GitRepo::wefton_made(),
            &git_checkout(ROOT)
        ),
        Ok(None)
    );
}

#[test]
fn edge_probe_git_non_ascii_root_matches() {
    let process = git_checkout("C:\\仓库\\wefton\\");
    let root = Path::new("C:/仓库/wefton");
    assert_eq!(
        probe_git(
            root,
            &wefton_foundation::git_repo::GitRepo::wefton_made(),
            &process
        ),
        Ok(Some(git_identity()))
    );
}

#[test]
fn edge_probe_archive_empty_or_blank_file_is_none() {
    assert_eq!(probe_archive(&FakeFiles::with_build_info("")), Ok(None));
    assert_eq!(
        probe_archive(&FakeFiles::with_build_info("  \n\t ")),
        Ok(None)
    );
}

#[test]
fn edge_probe_archive_valid_control() {
    let archive = SourceArchive {
        commit: "0123456".to_string(),
        tag: Some("v2.3.4".to_string()),
        date: "2026-10-24".to_string(),
    };
    assert_eq!(
        probe_archive(&FakeFiles::with_build_info(ARCHIVE_WITH_TAG)),
        Ok(Some(archive))
    );
}

#[test]
fn edge_probe_archive_extra_field_is_none() {
    let text = format!("{ARCHIVE_WITH_TAG}|extra");
    assert_eq!(probe_archive(&FakeFiles::with_build_info(&text)), Ok(None));
}

#[test]
fn edge_probe_archive_41_hex_is_none() {
    let long = "0123456789abcdef0123456789abcdef012345670|HEAD|2026-10-24";
    assert_eq!(probe_archive(&FakeFiles::with_build_info(long)), Ok(None));
}

fn tag_of(text: &str) -> Option<String> {
    let archive = probe_archive(&FakeFiles::with_build_info(text)).expect("no error");
    archive.expect("archive present").tag
}

#[test]
fn edge_probe_archive_non_ascii_tag_kept() {
    let text = "0123456789abcdef0123456789abcdef01234567|HEAD -> main, tag: 版本1|2026-10-24";
    assert_eq!(tag_of(text), Some("版本1".to_string()));
}

#[test]
fn edge_probe_archive_first_tag_item_wins() {
    let text = "0123456789abcdef0123456789abcdef01234567|HEAD -> main, tag: v1, tag: v2|2026-10-24";
    assert_eq!(tag_of(text), Some("v1".to_string()));
}

#[test]
fn edge_probe_archive_read_error_is_none() {
    assert_eq!(probe_archive(&FakeFiles::read_error()), Ok(None));
}

#[test]
fn edge_version_positional_is_usage_error() {
    for word in ["", "  ", "版本"] {
        let err = ver_plain(&[word]).expect_err("usage error");
        assert_usage_error(&err);
        let message = format!("version takes no positional arguments, got: {word}");
        assert_eq!(err.message, message);
    }
}

#[test]
fn edge_version_unknown_flag_is_usage_error() {
    for flag in ["--bogus", "-1"] {
        let err = ver_plain(&[flag]).expect_err("usage error");
        assert_eq!(err.code, ErrorCode::InvalidInput);
        assert_usage_error(&err);
        assert!(err.message.contains("未知選項") && err.message.contains(flag));
    }
}

#[test]
fn edge_version_repeated_json_is_ok() {
    assert_eq!(ver_plain(&["--json", "--json"]), Ok(version_only()));
}

#[test]
fn edge_version_package_text_is_verbatim() {
    let process = FakeProcess::new(&[]);
    for package in ["", "   ", "版本"] {
        let info = version(
            &[],
            package,
            Path::new(ROOT),
            &wefton_foundation::git_repo::GitRepo::wefton_made(),
            &FakeFiles::absent(),
            &process,
        );
        assert_eq!(info.expect("version only").version, package);
    }
    let empty = version(
        &[],
        "",
        Path::new(ROOT),
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
        &FakeFiles::absent(),
        &process,
    );
    let note = format!("; version only (not a git checkout, no archive info){NO_BROWSER}");
    assert_eq!(text(&empty.expect("version only")), note);
    assert_eq!(ver_plain(&[]), Ok(version_only()));
}

#[test]
fn edge_version_unmatched_root_is_version_only() {
    let root = version(
        &[],
        "0.1.0",
        Path::new(""),
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
        &FakeFiles::absent(),
        &git_checkout(ROOT),
    );
    assert_eq!(root, Ok(version_only()));
    let blank = version(
        &[],
        "0.1.0",
        Path::new("   "),
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
        &FakeFiles::absent(),
        &git_checkout(ROOT),
    );
    assert_eq!(blank, Ok(version_only()));
}

#[test]
fn edge_version_non_ascii_root_matches() {
    let process = git_checkout("C:\\仓库\\wefton\\");
    let info = version(
        &[],
        "0.1.0",
        Path::new("C:/仓库/wefton"),
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
        &FakeFiles::absent(),
        &process,
    );
    assert_eq!(info.expect("git identity").git, Some(git_identity()));
}

#[test]
fn edge_version_valid_git_root() {
    assert_eq!(
        ver(&[], &FakeFiles::absent(), &git_checkout(ROOT)),
        Ok(git_info())
    );
}

#[test]
fn edge_version_boundary_read_error_is_version_only() {
    assert_eq!(
        ver(&[], &FakeFiles::read_error(), &FakeProcess::new(&[])),
        Ok(version_only())
    );
}

#[test]
fn edge_version_git_unavailable_falls_back() {
    let files = FakeFiles::with_build_info(ARCHIVE_WITH_TAG);
    let info = ver(&[], &files, &FakeProcess::new(&[])).expect("archive identity");
    assert_eq!(info.git, None);
    assert_eq!(
        info.source_archive.and_then(|archive| archive.tag),
        Some("v2.3.4".to_string())
    );
}

fn note_info(version_text: &str) -> VersionInfo {
    VersionInfo {
        version: version_text.to_string(),
        git: None,
        source_archive: None,
        note: Some(NOTE.to_string()),
        browser: None,
        list_sequence: None,
    }
}

#[test]
fn edge_render_version_text_is_verbatim() {
    let note = format!("; version only (not a git checkout, no archive info){NO_BROWSER}");
    assert_eq!(text(&note_info("")), note);
    assert_eq!(text(&note_info("   ")), format!("   {note}"));
    assert_eq!(text(&note_info("版本")), format!("版本{note}"));
}

#[test]
fn edge_render_lang_does_not_change_text() {
    let english = render_version(&git_info(), false, Language::En).expect("text form");
    assert_eq!(
        english,
        "0.1.0 (v0.1.0-0-g1234567, 1234567); browser not built in"
    );
    let zh = render_version(&git_info(), false, Language::ZhTw).expect("text form");
    assert_eq!(zh, english);
}

fn counts_for(data_dir: &str, plugins: usize) -> Res<StatusCounts> {
    let plugins = FakePlugins {
        entries: plugins,
        ..Default::default()
    };
    status(Path::new(data_dir), &FakeProjects::default(), &plugins)
}

#[test]
fn edge_status_data_dir_is_echoed() {
    assert_eq!(
        counts_for("", 0).map(|counts| counts.data_dir),
        Ok(PathBuf::new())
    );
    assert_eq!(
        counts_for("   ", 0).map(|counts| counts.data_dir),
        Ok(PathBuf::from("   "))
    );
    let non_ascii = counts_for("D:/数据", 0).map(|counts| counts.data_dir);
    assert_eq!(non_ascii, Ok(PathBuf::from("D:/数据")));
}

#[test]
fn edge_status_valid_counts() {
    let expected = StatusCounts {
        data_dir: PathBuf::from("D:/data"),
        projects: 0,
        plugins: 2,
        active_worktrees: 0,
    };
    assert_eq!(counts_for("D:/data", 2), Ok(expected));
}

#[test]
fn edge_status_plugin_error_propagates() {
    let error = io_error("plugin inventory failed");
    let plugins = FakePlugins {
        error: Some(error.clone()),
        ..Default::default()
    };
    let result = status(Path::new("D:/data"), &FakeProjects::default(), &plugins);
    assert_eq!(result, Err(error));
}

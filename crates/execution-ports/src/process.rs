#[derive(Clone, PartialEq, Eq)]
pub struct ProcessSpawnRequest {
    pub command: String,
    pub argv: Vec<String>,
    pub cwd: std::path::PathBuf,
    pub environment: wefton_contracts::child_env::ChildEnvironment,
    pub controls: SpawnControls,
    pub deadline: wefton_contracts::platform_records::PlatformDeadline,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct SpawnControls {
    pub cgroup: Option<CgroupPlacement>,
    pub inherited_fds: Vec<InheritedFd>,
    pub stdio_null: bool,
    pub systemd_scope_oom: bool,
}
impl SpawnControls {
    pub fn none() -> Self {
        Self::default()
    }
    pub fn is_none(&self) -> bool {
        self.cgroup.is_none()
            && self.inherited_fds.is_empty()
            && !self.stdio_null
            && !self.systemd_scope_oom
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CgroupPlacement {
    pub path: std::path::PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ControlFdRef(pub u64);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ControlFdPurpose {
    BwrapInfo,
    BwrapBlockFd,
    SeccompFilter,

    SecretArgs,
    NamespaceFd,
    MountSource,
    /// A reviewed runtime binary, held close-on-exec and named by
    /// number in a `--ro-bind /proc/self/fd/N` argument: the spawn
    /// clears close-on-exec on it, like every entry, and adds no flag.
    ReviewedBinary,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InheritedFd {
    pub target: u32,
    pub source: ControlFdRef,
    pub purpose: ControlFdPurpose,
}

impl std::fmt::Debug for ProcessSpawnRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProcessSpawnRequest")
            .field("command", &self.command)
            .field("argv", &self.argv)
            .field("cwd", &self.cwd)
            .field("environment", &format_args!("<redacted>"))
            .field("controls", &self.controls)
            .field("deadline", &self.deadline)
            .finish()
    }
}

pub struct ChildHandle {
    pub tree: wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    pub stdin: Box<dyn std::io::Write + Send>,
    pub stdout: Box<dyn std::io::Read + Send>,
    pub stderr: Box<dyn std::io::Read + Send>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SpawnReconcileToken(pub String);

#[allow(clippy::large_enum_variant)]
pub enum Reconciled {
    Adopted(ChildHandle),
    ClosedAbsent(String),
    StillPending,
}

#[allow(clippy::large_enum_variant)]
pub enum SpawnOutcome {
    Started(ChildHandle),
    Uncertain {
        token: SpawnReconcileToken,
        root_pid: Option<u32>,
    },
    Refused(wefton_foundation::core_error::WeftonError),
}

impl SpawnOutcome {
    pub fn is_started(&self) -> bool {
        matches!(self, Self::Started(_))
    }

    pub fn into_result(self) -> Result<ChildHandle, wefton_foundation::core_error::WeftonError> {
        use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
        match self {
            Self::Started(handle) => Ok(handle),
            Self::Refused(error) => Err(error),
            Self::Uncertain { token, root_pid } => {
                let mut details = std::collections::BTreeMap::new();
                details.insert("reason".into(), JsonValue::String("spawn_uncertain".into()));
                details.insert("spawn_reconcile_token".into(), JsonValue::String(token.0));
                if let Some(pid) = root_pid {
                    details.insert(
                        "root_pid".into(),
                        JsonValue::Number(JsonNumber::Unsigned(u64::from(pid))),
                    );
                }
                Err(WeftonError {
                    code: ErrorCode::IoError,
                    message: "process spawn outcome uncertain".into(),
                    details,
                })
            }
        }
    }
}

pub fn is_spawn_uncertain(error: &wefton_foundation::core_error::WeftonError) -> bool {
    matches!(error.details.get("reason"), Some(wefton_foundation::core_error::JsonValue::String(reason)) if reason == "spawn_uncertain")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalProbeStatus {
    NotFound,
    PresentUnverified,
    PresentUnrunnable,
    ProbeTimeout,
    ProbeError,
    CleanupIncomplete,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalProbeReason {
    ShimUnresolvable,
    ExecutableUnrunnable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeLaunch {
    pub command: String,
    pub args: Vec<String>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct LocalProbeRequest {
    pub name: String,
    pub version_args: Vec<String>,
    pub help_args: Vec<String>,
    pub documented_flags: Vec<String>,
    pub env: wefton_contracts::child_env::ChildEnvironment,
    pub timeout: std::time::Duration,
    pub cleanup_timeout: std::time::Duration,
    pub launch: Option<crate::process::ProbeLaunch>,
}

impl std::fmt::Debug for LocalProbeRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalProbeRequest")
            .field("name", &self.name)
            .field("version_args", &self.version_args)
            .field("help_args", &self.help_args)
            .field("documented_flags", &self.documented_flags)
            .field("env", &format_args!("<redacted>"))
            .field("timeout", &self.timeout)
            .field("cleanup_timeout", &self.cleanup_timeout)
            .field("launch", &self.launch)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalProbeResult {
    pub name: String,
    pub found: bool,
    pub path: Option<String>,
    pub version: Option<String>,
    pub help_flags_observed: Vec<String>,
    pub status: crate::process::LocalProbeStatus,
    pub note: String,
    pub reason: Option<crate::process::LocalProbeReason>,
}

pub trait LocalProbePort: Send + Sync {
    fn probe_local_executable(
        &self,
        _request: &crate::process::LocalProbeRequest,
    ) -> Result<crate::process::LocalProbeResult, wefton_foundation::core_error::WeftonError>;
    fn is_pid_alive(&self, _pid: u32) -> Result<bool, wefton_foundation::core_error::WeftonError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StatusExcludeSkipReason {
    GitFailed,
    CleanupUnconfirmed,
    PathInvalid,
    PathOutsideGitDir,
    PathIdentityUnconfirmed,
    ReadFailed,
    CreateDirectoryFailed,
    WriteFailed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StatusExcludeOutcome {
    Applied,
    AlreadyPresent,
    Skipped {
        reason: crate::process::StatusExcludeSkipReason,
    },
}

pub trait StatusExclusionPort: Send + Sync {
    fn exclude_from_status(
        &self,
        _repo: &std::path::Path,
        _entry: &str,
        _git: &wefton_foundation::git_repo::GitRepo,
    ) -> crate::process::StatusExcludeOutcome;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitRunOutput {
    pub exit_code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

pub type GitObservationClock = Box<dyn Fn() -> std::time::Duration + Send + Sync>;

/// A git command ready for the process port: program, arguments and whole environment.
/// Keep the value until the run ended: its controls lend a file it owns.
#[derive(Debug)]
pub struct PreparedGit {
    pub command: String,
    pub argv: Vec<String>,
    pub environment: wefton_contracts::child_env::ChildEnvironment,
    pub controls: SpawnControls,
    pub lent: Option<Box<dyn std::any::Any + Send + Sync>>,
}

/// The git runner of a process port that has none of its own: it prepares and runs
/// nothing, so no port starts git except through the runner that confines workspaces.
/// 沒有自己 git 執行器的埠：一律拒絕。
pub struct PlainGitOnly;

impl GitRunPort for PlainGitOnly {
    fn run_git(
        &self,
        _cwd: &std::path::Path,
        _args: &[String],
        _env: &wefton_contracts::child_env::ChildEnvironment,
        _stdin: Option<&[u8]>,
        _repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<GitRunOutput, wefton_foundation::core_error::WeftonError> {
        Err(git_refused())
    }
}

fn git_refused() -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "git cannot be run safely here / 此處無法安全執行 git".into(),
        details: Default::default(),
    }
}

/// Timing limits for one step within a repository copy.
#[derive(Clone, Copy)]
pub struct GitCopyTiming {
    pub idle: std::time::Duration,
    pub remaining: std::time::Duration,
    pub max_file_bytes: u64,
}

/// Consume a Git stderr fragment or, at a sampling tick, the received pack size.
/// Return true for a measurable advance.
pub type GitCopyObserver<'a> = dyn FnMut(&[u8], Option<u64>) -> bool + 'a;

/// `-c` settings that neuter every repository setting that can name a
/// program, for git running directly on the host: no file monitor, no ssh
/// or credential program, no pager or editor program, no signing program,
/// no alternate-refs command, no outside diff program, and no submodule
/// recursion or summary that could hide or fetch more. Every transport but
/// the file one is shut, so a repository `url.*.insteadOf` cannot rewrite
/// a local path into `git://`, `http(s)://` or `ssh` and reach
/// `core.gitProxy` or a network program that way; local-path and `file://`
/// fetches keep working. One list serves [`review_git_argv_extra`] and, in
/// `wefton-process`, `host_git`'s direct paths and `neutral()`, so no
/// caller can forget one. The hooks path is not listed: each user passes
/// its own value for its platform. Filters, merge drivers and text
/// conversion take arbitrary names and cannot be neutered this way; on
/// Linux a repository command without a sandbox is refused instead.
pub const DIRECT_GIT_NEUTER_SETTINGS: &[&str] = &[
    "core.fsmonitor=false",
    "core.sshCommand=false",
    "core.askPass=false",
    "credential.helper=",
    "core.pager=cat",
    "core.editor=false",
    "protocol.git.allow=never",
    "protocol.http.allow=never",
    "protocol.https.allow=never",
    "protocol.ssh.allow=never",
    "protocol.ext.allow=never",
    "gpg.program=false",
    "core.alternateRefsCommand=",
    "core.longpaths=true",
    "diff.external=",
    "submodule.recurse=false",
    "diff.submodule=short",
    "status.submoduleSummary=false",
];

/// Subcommands that only show a diff: `diff` itself and the plumbing that
/// prints one. [`direct_git_shows_diff`] covers the porcelain around them.
pub fn direct_git_diff_family(subcommand: &str) -> bool {
    matches!(
        subcommand,
        "diff" | "diff-tree" | "diff-index" | "diff-files"
    )
}

/// Subcommands whose output a repository could steer through an outside
/// diff program or a text filter: the diff family plus `show`, `log` and
/// `whatchanged`, which show diffs too.
pub fn direct_git_shows_diff(subcommand: &str) -> bool {
    direct_git_diff_family(subcommand) || matches!(subcommand, "show" | "log" | "whatchanged")
}

/// Where the git subcommand starts among its words: past `-C`, `-c`,
/// `--git-dir` and `--work-tree` with their values, and past every other
/// leading option. A leading option never hides the subcommand from the
/// `--no-ext-diff`/`--no-textconv` below.
pub fn git_subcommand_at(words: &[&str]) -> usize {
    let mut at = 0;
    while let Some(word) = words.get(at) {
        if *word == "-c" || *word == "-C" || *word == "--git-dir" || *word == "--work-tree" {
            at += 2;
        } else if word.starts_with('-') {
            at += 1;
        } else {
            break;
        }
    }
    at.min(words.len())
}

/// The one way a review starts a git command whose output it shows or counts.
/// The repository's own settings stay unread for everything that could start a
/// program or skew what is shown: replace refs are off, no outside diff
/// program or text filter runs, submodule bumps are never hidden, the file
/// watcher stays off, worker hooks never run, and the attribute, ignore and
/// mode settings that a worker could write are pinned to fixed values. `args` is the subcommand
/// with its words (`diff`, `ls-tree`, `cat-file`, ...), with leading global
/// options (`-c`, `-C`, `--git-dir`, ...) skipped when the subcommand is
/// found; the result is the full argv for the runner. Every caller of a review
/// git command goes through here (or [`review_git_argv_extra`]), so a new
/// caller cannot forget a setting; the table test in `wefton-review` names
/// them all.
pub fn review_git_argv(args: &[&str]) -> Vec<String> {
    review_git_argv_extra(&[], args)
}

/// [`review_git_argv`] with extra `key=value` settings the caller needs (kept
/// after the fixed ones, before the subcommand).
pub fn review_git_argv_extra(extra: &[&str], args: &[&str]) -> Vec<String> {
    let mut out = vec!["--no-replace-objects".to_string()];
    // No hook of the checkout ever runs, on any command including
    // `commit` (`--no-verify` alone would still run `post-commit`).
    // A missing path counts as empty, so this also holds on Windows.
    out.push("-c".to_string());
    out.push("core.hooksPath=/dev/null".to_string());
    for setting in DIRECT_GIT_NEUTER_SETTINGS
        .iter()
        .chain(
            [
                // A missing file counts as empty, so these also hold on Windows.
                "core.attributesFile=/dev/null",
                "core.excludesFile=/dev/null",
                "core.autocrlf=false",
                "core.fileMode=true",
            ]
            .iter(),
        )
        .chain(extra.iter())
    {
        out.push("-c".to_string());
        out.push(setting.to_string());
    }
    // Past the caller's own leading global options to the subcommand.
    let at = git_subcommand_at(args);
    let (leading, rest) = args.split_at(at.min(args.len()));
    out.extend(leading.iter().map(|word| (*word).to_string()));
    // No pager program of the repository ever runs, on any command:
    // `core.pager=cat` alone does not stop `pager.<cmd>` on a terminal.
    // Without a subcommand no flag is added: after the flags git would
    // misread it.
    if !rest.is_empty() {
        out.push("--no-pager".to_string());
    }
    let mut words = rest.iter();
    match words.next() {
        // Right after the subcommand: after `--` it would be a pathspec.
        // Fixed prefixes and no color keep reviewer text stable; text
        // conversion stays off (text itself is the caller's choice).
        // `show`, `log` and `whatchanged` show diffs too, so the two
        // safety flags cover them as well; the cosmetic ones stay with
        // the diff family itself.
        Some(sub) if direct_git_shows_diff(sub) => {
            out.push(rest[0].to_string());
            out.push("--no-ext-diff".to_string());
            out.push("--no-textconv".to_string());
            if direct_git_diff_family(sub) {
                out.extend(
                    [
                        "--ignore-submodules=none",
                        "--no-color",
                        "--src-prefix=a/",
                        "--dst-prefix=b/",
                        "--submodule=short",
                    ]
                    .into_iter()
                    .map(str::to_string),
                );
            }
            // A caller `--ext-diff`/`--textconv` would stand after the
            // negations and win (git is last-wins), so it becomes its
            // negation instead: past `--` words are pathspecs and stay.
            let mut options = true;
            for word in words {
                if options && *word == "--ext-diff" {
                    out.push("--no-ext-diff".to_string());
                } else if options && *word == "--textconv" {
                    out.push("--no-textconv".to_string());
                } else {
                    out.push((*word).to_string());
                }
                if *word == "--" {
                    options = false;
                }
            }
        }
        _ => {
            out.extend(rest.iter().map(|word| (*word).to_string()));
        }
    }
    out
}

pub trait GitRunPort: Send + Sync {
    /// Prepare `git <args>` started in `cwd`, for a caller that starts it through the
    /// process port. Only the runner that confines workspaces prepares a command.
    /// `repo` says whose repository it runs for; there is no default.
    fn prepare_git(
        &self,
        _cwd: &std::path::Path,
        _args: Vec<String>,
        _env: &wefton_contracts::child_env::ChildEnvironment,
        _repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<PreparedGit, wefton_foundation::core_error::WeftonError> {
        Err(git_refused())
    }

    /// Finish a prepared git run after the child process has exited and been
    /// proven dead: on Linux verifies Wall 2 and refuses with the offending
    /// entry name if any git instruction entry was tampered with.
    fn finish_prepared_git(
        &self,
        _lent: &mut Option<Box<dyn std::any::Any + Send + Sync>>,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Ok(())
    }

    /// Say that wefton alone fills the empty `folder`, until the answer is dropped. A
    /// runner that does not confine anything has nothing to do.
    fn filling_folder(
        &self,
        _folder: &std::path::Path,
    ) -> Result<Box<dyn std::any::Any>, wefton_foundation::core_error::WeftonError> {
        Ok(Box::new(()))
    }

    fn monitored_git_clock(
        &self,
    ) -> Result<GitObservationClock, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "monitored Git clock is unavailable".into(),
            details: Default::default(),
        })
    }

    fn run_git_monitored(
        &self,
        _cwd: &std::path::Path,
        _args: &[String],
        _env: &wefton_contracts::child_env::ChildEnvironment,
        _timeout: std::time::Duration,
        _sample: &mut dyn FnMut() -> Result<(), wefton_foundation::core_error::WeftonError>,
        _repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<GitRunOutput, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "monitored Git runner is unavailable".into(),
            details: Default::default(),
        })
    }

    /// Report a measured copy percentage to the host that requested it.
    fn publish_copy_progress(&self, _percent: u8) {}

    /// Try a copy-on-write snapshot of the source packs. Keep them only if the
    /// caller verifies that they contain exactly the requested history.
    fn snapshot_git_pack(
        &self,
        _source: &std::path::Path,
        _destination: &std::path::Path,
        _verify: &mut dyn FnMut() -> Result<bool, wefton_foundation::core_error::WeftonError>,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        Ok(false)
    }

    /// Run a copy step with an idle limit and a remaining total budget.
    fn run_git_while_busy(
        &self,
        cwd: &std::path::Path,
        args: &[String],
        env: &wefton_contracts::child_env::ChildEnvironment,
        timing: GitCopyTiming,
        _observe: &mut GitCopyObserver<'_>,
        repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<GitRunOutput, wefton_foundation::core_error::WeftonError> {
        self.run_git_with_timeout(cwd, args, env, timing.idle.min(timing.remaining), repo)
    }

    fn clean_head_for_replay(
        &self,
        _cwd: &std::path::Path,
        _repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Option<String> {
        None
    }

    fn head_commit(
        &self,
        cwd: &std::path::Path,
        repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<String, wefton_foundation::core_error::WeftonError> {
        use wefton_foundation::core_error::{ErrorCode, WeftonError};
        let env = [("GIT_DIR".into(), ".git".into())].into_iter().collect();
        let output = self.run_git(
            cwd,
            &review_git_argv(&["rev-parse", "--verify", "HEAD^{commit}"]),
            &env,
            None,
            repo,
        )?;
        if output.exit_code == 0
            && let Ok(head) = std::str::from_utf8(&output.stdout)
        {
            let head = head.trim();
            if head.len() == 40 && head.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return Ok(head.to_ascii_lowercase());
            }
        }
        Err(WeftonError {
            code: ErrorCode::IoError,
            message: "Could not resolve the worktree commit / 無法解析工作區提交".into(),
            details: Default::default(),
        })
    }

    fn run_git_with_timeout(
        &self,
        _cwd: &std::path::Path,
        _args: &[String],
        _env: &wefton_contracts::child_env::ChildEnvironment,
        _timeout: std::time::Duration,
        _repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<GitRunOutput, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "Bounded Git execution is unavailable / 無法在指定時間內執行 Git".into(),
            details: std::collections::BTreeMap::from([(
                "reason".into(),
                wefton_foundation::core_error::JsonValue::String("git_timeout_unavailable".into()),
            )]),
        })
    }

    /// Run git in `cwd`. `repo` says whose repository it runs for; there is no
    /// default and no `None`: every caller names its repository with one of the four
    /// [`GitRepo`] constructors.
    ///
    /// [`GitRepo`]: wefton_foundation::git_repo::GitRepo
    fn run_git(
        &self,
        _cwd: &std::path::Path,
        _args: &[String],
        _env: &wefton_contracts::child_env::ChildEnvironment,
        _input: Option<&[u8]>,
        _repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<crate::process::GitRunOutput, wefton_foundation::core_error::WeftonError>;

    /// Runs git and hands its output to `read` as it comes, so that the content of a
    /// repository is never held whole. A git that stops making progress is stopped; there
    /// is no limit on the whole time. The answer has git's exit code and no output; a
    /// failure of `read` is returned as it is. A runner that cannot stream captures the
    /// output first.
    /// 邊執行 git 邊把輸出交給 `read`，儲存庫內容不會整份放在記憶體。git 沒有進展才停止。
    fn read_git(
        &self,
        cwd: &std::path::Path,
        args: &[String],
        env: &wefton_contracts::child_env::ChildEnvironment,
        input: Option<&mut GitInput<'_>>,
        read: &mut GitReader<'_>,
        repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<GitRunOutput, wefton_foundation::core_error::WeftonError> {
        let input = input
            .map(|input| {
                let mut bytes = Vec::new();
                input.read_to_end(&mut bytes).map(|_| bytes)
            })
            .transpose()
            .map_err(|_| git_refused())?;
        let mut output = self.run_git(cwd, args, env, input.as_deref(), repo)?;
        let stdout = std::mem::take(&mut output.stdout);
        if output.exit_code == 0 {
            read(&mut stdout.as_slice())?;
        }
        Ok(output)
    }
}

/// What a streamed git command is given.
pub type GitInput<'a> = dyn std::io::Read + Send + 'a;

/// What reads the output of a streamed git command.
pub type GitReader<'a> = dyn FnMut(&mut dyn std::io::Read) -> Result<(), wefton_foundation::core_error::WeftonError>
    + 'a;

/// Whom a signal is for. A number alone is never enough: the native side
/// signals a recorded process only where the record proves the live one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignalTarget {
    /// The process recorded with this start identity.
    Recorded {
        pid: u32,
        started: std::time::SystemTime,
    },
    /// No start was ever recorded and a person forced the stop.
    UnrecordedByForce { pid: u32 },
}

/// Live members retained across a polite stop, even if their parent exits.
pub trait TurnRemainder {
    fn gone(&self) -> bool;
    fn force(&self);
    /// Whether the ask delivered TERM to at least one member. When false,
    /// nobody can be flushing: the caller skips the grace wait and goes
    /// straight to the force stage.
    fn asked_any(&self) -> bool {
        true
    }
}

impl TurnRemainder for () {
    fn gone(&self) -> bool {
        true
    }
    fn force(&self) {}
}

impl SignalTarget {
    pub fn pid(&self) -> u32 {
        match self {
            Self::Recorded { pid, .. } | Self::UnrecordedByForce { pid } => *pid,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitResource {
    Memory,
    Processes,
    Disk,
    Entries,
    KeptBuilds,
    KeptBuildEntries,
    KeptBuildDepth,
    KeptBuildUnreadable,
    DiskFloor,
    DiskFloorUnseen,
}

impl LimitResource {
    pub fn name(self) -> &'static str {
        match self {
            Self::Memory => "memory",
            Self::Processes => "processes",
            Self::Disk => "disk",
            Self::Entries => "disk_entries",
            Self::KeptBuilds => "kept_builds",
            Self::KeptBuildEntries => "kept_build_entries",
            Self::KeptBuildDepth => "kept_build_depth",
            Self::KeptBuildUnreadable => "kept_build_unreadable",
            Self::DiskFloor => "disk_floor",
            Self::DiskFloorUnseen => "disk_floor_unseen",
        }
    }
}

/// The observation that caused a stop, captured before the scope disappears.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LimitStop {
    pub resource: LimitResource,
    pub observed: Option<u64>,
    pub budget: Option<u64>,
    pub space_id: String,
    pub reviewer: bool,
}

impl LimitStop {
    pub fn new(resource: LimitResource, observed: Option<u64>, budget: Option<u64>) -> Self {
        Self {
            resource,
            observed,
            budget,
            space_id: String::new(),
            reviewer: false,
        }
    }

    pub fn failure(&self) -> wefton_foundation::core_error::WeftonError {
        use wefton_contracts::printed_commands::PrintedCommand;
        use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
        let role = if self.reviewer { "reviewer" } else { "worker" };
        let (reason, label, translated, key, unit) = match self.resource {
            LimitResource::Memory => (
                "worker_memory_exceeded",
                "memory limit exceeded",
                "記憶體上限已超出",
                "memory",
                "bytes",
            ),
            LimitResource::Processes => (
                "worker_process_cap_exceeded",
                "process cap reached",
                "已達處理程序上限",
                "processes",
                "tasks",
            ),
            LimitResource::Disk => (
                "worker_disk_exceeded",
                "disk budget exceeded",
                "磁碟預算已超出",
                "disk",
                "bytes",
            ),
            LimitResource::Entries => (
                "worker_disk_entries_exceeded",
                "entry count exceeded",
                "項目數已超出",
                "entries",
                "entries",
            ),
            LimitResource::KeptBuilds => (
                "kept_builds_exceeded",
                "kept build folder cap exceeded",
                "保留的建置資料夾已超出上限",
                "retention.build_cache_project_gb",
                "bytes",
            ),
            LimitResource::KeptBuildEntries => (
                "kept_build_entries_exceeded",
                "kept build folder entry count exceeded",
                "保留的建置資料夾項目數已超出上限",
                "retention.build_cache_project_entries",
                "entries",
            ),
            LimitResource::KeptBuildDepth => (
                "kept_build_depth_exceeded",
                "the build folder is deeper than wefton can bound",
                "建置資料夾深度超出 wefton 可測量的上限",
                "build folder depth",
                "levels",
            ),
            LimitResource::KeptBuildUnreadable => (
                "kept_build_unreadable",
                "the build folder could not be read",
                "無法讀取建置資料夾",
                "unreadable build folders",
                "folders",
            ),
            LimitResource::DiskFloor => (
                "worker_disk_floor_reached",
                "data disk free-space floor reached and this turn grew most",
                "資料磁碟已達可用空間下限，且此回合增長最多",
                "",
                "bytes free",
            ),
            LimitResource::DiskFloorUnseen => (
                "worker_disk_floor_unseen",
                "data disk free-space floor reached and this turn’s folder could not be listed",
                "資料磁碟已達可用空間下限，且此回合的資料夾無法列出",
                "",
                "bytes free",
            ),
        };
        // Every command below renders from the command table, so a
        // command that does not exist cannot be printed. The process cap
        // lives in the sandbox file with no apply command: like main, the
        // remedy lowers the fan-out and inspects, never a file apply.
        let (setting, command) = match self.resource {
            LimitResource::Processes => (
                "sandbox pids_limit".to_string(),
                PrintedCommand::limits_spaces(None).render("wefton"),
            ),
            LimitResource::KeptBuilds => (
                key.into(),
                PrintedCommand::limits_set(&format!("{key}=<GiB>")).render("wefton"),
            ),
            LimitResource::KeptBuildEntries => (
                key.into(),
                PrintedCommand::limits_set(&format!("{key}=<count>")).render("wefton"),
            ),
            LimitResource::KeptBuildDepth | LimitResource::KeptBuildUnreadable => (
                key.into(),
                PrintedCommand::limits_spaces(if self.space_id.is_empty() {
                    None
                } else {
                    Some(&self.space_id)
                })
                .render("wefton"),
            ),
            LimitResource::DiskFloor | LimitResource::DiskFloorUnseen => (
                "data disk free space".into(),
                PrintedCommand::limits_spaces(None).render("wefton"),
            ),
            _ => (
                format!("policy.limits.{key}.{role}"),
                PrintedCommand::limits_set(&format!("{key}.{role}=<value>")).render("wefton"),
            ),
        };
        let inspect = PrintedCommand::limits_spaces(if self.space_id.is_empty() {
            None
        } else {
            Some(&self.space_id)
        })
        .render("wefton");
        let amount =
            |value: Option<u64>| value.map_or_else(|| "unavailable".into(), |n| n.to_string());
        let (remedy, remedy_zh) = match self.resource {
            LimitResource::KeptBuildDepth | LimitResource::KeptBuildUnreadable => (
                "check the build folder".to_string(),
                "並檢查建置資料夾".to_string(),
            ),
            LimitResource::DiskFloor | LimitResource::DiskFloorUnseen => (
                "free space on the data disk".to_string(),
                "並釋放資料磁碟空間".to_string(),
            ),
            LimitResource::Processes => (
                "lower the turn's fan-out".to_string(),
                "或降低回合的並行數".to_string(),
            ),
            _ => (
                format!("raise it with `{command}`"),
                format!("並以 `{command}` 調高"),
            ),
        };
        let mut details = std::collections::BTreeMap::from([
            ("reason".into(), JsonValue::String(reason.into())),
            (
                "limitResource".into(),
                JsonValue::String(self.resource.name().into()),
            ),
            ("setting".into(), JsonValue::String(setting.clone())),
            ("command".into(), JsonValue::String(command.clone())),
            ("inspectCommand".into(), JsonValue::String(inspect.clone())),
        ]);
        for (key, value) in [("observed", self.observed), ("budget", self.budget)] {
            if let Some(value) = value {
                details.insert(key.into(), JsonValue::Number(JsonNumber::Unsigned(value)));
            }
        }
        let zh_role = if self.reviewer {
            "審查者"
        } else {
            "工作者"
        };
        WeftonError {
            code: ErrorCode::IoError,
            message: format!(
                "{label} ({} / {} {unit}, {setting}). Inspect with `{inspect}` and {remedy}. / {zh_role}：{translated}。請以 `{inspect}` 查看，{remedy_zh}。",
                amount(self.observed),
                amount(self.budget)
            ),
            details,
        }
    }
}

pub trait ProcessPort: Send + Sync {
    /// The git runner that prepares git commands started through this port. An adapter
    /// that wraps another port passes this on.
    fn git_runner(&self) -> &dyn GitRunPort {
        &PlainGitOnly
    }

    /// Whether a process of this user works in `folder` or holds a file in it open.
    /// A port that cannot look says no.
    fn folder_in_use(&self, _folder: &std::path::Path) -> bool {
        false
    }

    fn probe_owner_process(
        &self,
        _pid: u32,
        _start_identity: &str,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<crate::owner_process::OwnerProcessStatus, wefton_foundation::core_error::WeftonError>
    {
        Ok(crate::owner_process::OwnerProcessStatus::Unconfirmed)
    }

    fn wait_exit(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<Option<crate::process::ChildExit>, wefton_foundation::core_error::WeftonError>;
    fn spawn_detached(
        &self,
        _request: &crate::process::ProcessSpawnRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        wefton_foundation::core_error::WeftonError,
    >;
    fn spawn(
        &self,
        _request: &crate::process::ProcessSpawnRequest,
    ) -> Result<crate::process::ChildHandle, wefton_foundation::core_error::WeftonError>;

    fn spawn_owned(&self, request: &ProcessSpawnRequest) -> SpawnOutcome {
        match self.spawn(request) {
            Ok(handle) => SpawnOutcome::Started(handle),
            Err(error) => SpawnOutcome::Refused(error),
        }
    }

    /// A daemon's one-turn session host. Keep the pipes and ownership handle
    /// for normal supervision, but let a replacement daemon observe the
    /// existing session after a crash on platforms that support it.
    fn spawn_runner_turn(&self, request: &ProcessSpawnRequest) -> SpawnOutcome {
        self.spawn_owned(request)
    }
    fn reconcile_uncertain(
        &self,
        _token: &SpawnReconcileToken,
    ) -> Result<Reconciled, wefton_foundation::core_error::WeftonError> {
        Ok(Reconciled::StillPending)
    }

    fn spawn_owned_scoped(
        &self,
        _request: &ProcessSpawnRequest,
        _work: &wefton_contracts::platform_tree_records::WorkIdentity,
        _work_ref: &str,
    ) -> SpawnOutcome {
        SpawnOutcome::Refused(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "scoped process spawn unavailable".into(),
            details: Default::default(),
        })
    }
    /// Observe the argv a retained handover receives for one turn.
    ///
    /// The retained container is already started, so the retained spawn hands
    /// over the started stdio and never launches a new child; this hook lets
    /// tests capture the argv the retained spawn actually received. The default
    /// is a no-op, so production behaviour is unchanged.
    fn observe_retained_spawn(&self, _request: &crate::process::ProcessSpawnRequest) {}
    fn check_fresh_identity(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeLivenessResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn sample_activity(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<
        wefton_contracts::activity_event::ProcessActivitySample,
        wefton_foundation::core_error::WeftonError,
    >;

    /// Sample members of an owned tree, including their process identifiers.
    fn sample_process_members(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Option<Vec<(u32, String)>> {
        None
    }

    fn stop_for_stream_drain(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        Ok(false)
    }

    /// The tree's scope ended and the system could not say why: it must not
    /// be reported as an ordinary exit.
    fn end_reason_unreadable(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> bool {
        false
    }

    fn oom_killed(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> bool {
        false
    }
    /// Task-limit evidence from this owned tree's scope.
    fn process_limit(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Option<ProcessLimitEvidence> {
        None
    }

    /// The resource whose breach action stopped this tree, if a limit
    /// stopped it. The default is unstopped.
    fn limit_stop_reason(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Option<LimitStop> {
        self.oom_killed(_tree)
            .then(|| LimitStop::new(LimitResource::Memory, None, None))
    }
    fn close_tree(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeCloseResult,
        wefton_foundation::core_error::WeftonError,
    >;

    fn signal_process(
        &self,
        _target: &SignalTarget,
        _force: bool,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "process signaling unavailable".to_string(),
            details: Default::default(),
        })
    }

    fn process_zombie(
        &self,
        _pid: u32,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        Ok(false)
    }

    /// Ask for shutdown without destroying the environment the worker
    /// needs to flush. None means that no target was found.
    fn ask_turn_stop(
        &self,
        target: &SignalTarget,
    ) -> Result<Option<Box<dyn TurnRemainder>>, wefton_foundation::core_error::WeftonError> {
        Ok(self
            .signal_tree(target, false)?
            .then(|| Box::new(()) as Box<dyn TurnRemainder>))
    }

    fn signal_tree(
        &self,
        target: &SignalTarget,
        force: bool,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        self.signal_process(target, force)
    }

    /// CPU time the tree of `pid` has used, in milliseconds, its ended
    /// children included where the platform keeps it. `None`: not readable.
    fn tree_cpu_ms(
        &self,
        _pid: u32,
    ) -> Result<Option<u64>, wefton_foundation::core_error::WeftonError> {
        Ok(None)
    }
    /// CPU attributable to a tool invocation. A descendant's age alone
    /// cannot establish this. Return `None` without attribution evidence.
    fn tool_cpu_ms(
        &self,
        _pid: u32,
    ) -> Result<Option<u64>, wefton_foundation::core_error::WeftonError> {
        Ok(None)
    }
    /// Sample total CPU time and its tool portion together when supported.
    fn tree_and_tool_cpu_ms(
        &self,
        pid: u32,
    ) -> Result<(Option<u64>, Option<u64>), wefton_foundation::core_error::WeftonError> {
        let total = self.tree_cpu_ms(pid)?;
        let tools = total.and_then(|_| self.tool_cpu_ms(pid).ok().flatten());
        Ok((total, tools))
    }
    fn tree_members(
        &self,
        pid: u32,
    ) -> Result<Vec<u32>, wefton_foundation::core_error::WeftonError> {
        Ok(if pid == 0 { Vec::new() } else { vec![pid] })
    }
    fn with_launch_cancellation(
        &self,
        _reference: &str,
        _cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> Option<std::sync::Arc<dyn ProcessPort>> {
        None
    }
    fn cancellation_requested(
        &self,
        _cancel_ref: &str,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "cancellation observation unavailable".to_string(),
            details: std::collections::BTreeMap::from([(
                "reason".to_string(),
                wefton_foundation::core_error::JsonValue::String(
                    "cancellation_observation_unavailable".to_string(),
                ),
            )]),
        })
    }
}

pub struct ChildExit {
    pub exit_code: Option<i32>,
    pub signal: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcessLimitEvidence {
    pub tasks: u64,
    pub stopped_by_host: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use wefton_contracts::printed_commands::ALL_ROUTES;
    use wefton_foundation::core_error::JsonValue;

    /// Every resource, each arm named: a new resource fails the build
    /// here until it joins the list.
    fn every_resource() -> Vec<LimitResource> {
        let resources = [
            LimitResource::Memory,
            LimitResource::Processes,
            LimitResource::Disk,
            LimitResource::Entries,
            LimitResource::KeptBuilds,
            LimitResource::KeptBuildEntries,
            LimitResource::KeptBuildDepth,
            LimitResource::KeptBuildUnreadable,
            LimitResource::DiskFloor,
            LimitResource::DiskFloorUnseen,
        ];
        for resource in resources {
            match resource {
                LimitResource::Memory
                | LimitResource::Processes
                | LimitResource::Disk
                | LimitResource::Entries
                | LimitResource::KeptBuilds
                | LimitResource::KeptBuildEntries
                | LimitResource::KeptBuildDepth
                | LimitResource::KeptBuildUnreadable
                | LimitResource::DiskFloor
                | LimitResource::DiskFloorUnseen => {}
            }
        }
        resources.to_vec()
    }

    fn uses_a_catalog_route(line: &str) -> bool {
        ALL_ROUTES.iter().any(|route| {
            let full = ["wefton", route].join(" ");
            line == full || line.starts_with(&format!("{full} "))
        })
    }

    #[test]
    fn every_stop_command_comes_from_the_command_table() {
        for resource in every_resource() {
            for reviewer in [false, true] {
                let stop = LimitStop {
                    space_id: "agent_1".to_string(),
                    reviewer,
                    ..LimitStop::new(resource, Some(8), Some(4))
                };
                let error = stop.failure();
                let role = if reviewer { "reviewer" } else { "worker" };
                let (reason, setting, action, remedy) = match resource {
                    LimitResource::Memory => (
                        "worker_memory_exceeded",
                        format!("policy.limits.memory.{role}"),
                        format!("memory.{role}="),
                        "調高",
                    ),
                    LimitResource::Disk => (
                        "worker_disk_exceeded",
                        format!("policy.limits.disk.{role}"),
                        format!("disk.{role}="),
                        "調高",
                    ),
                    LimitResource::Entries => (
                        "worker_disk_entries_exceeded",
                        format!("policy.limits.entries.{role}"),
                        format!("entries.{role}="),
                        "調高",
                    ),
                    LimitResource::Processes => (
                        "worker_process_cap_exceeded",
                        "sandbox pids_limit".into(),
                        "limits spaces".into(),
                        "降低回合的並行數",
                    ),
                    LimitResource::KeptBuilds => (
                        "kept_builds_exceeded",
                        "retention.build_cache_project_gb".into(),
                        "build_cache_project_gb=".into(),
                        "調高",
                    ),
                    LimitResource::KeptBuildEntries => (
                        "kept_build_entries_exceeded",
                        "retention.build_cache_project_entries".into(),
                        "build_cache_project_entries=".into(),
                        "調高",
                    ),
                    LimitResource::KeptBuildDepth => (
                        "kept_build_depth_exceeded",
                        "build folder depth".into(),
                        "spaces --space agent_1".into(),
                        "檢查建置資料夾",
                    ),
                    LimitResource::KeptBuildUnreadable => (
                        "kept_build_unreadable",
                        "unreadable build folders".into(),
                        "spaces --space agent_1".into(),
                        "檢查建置資料夾",
                    ),
                    LimitResource::DiskFloor => (
                        "worker_disk_floor_reached",
                        "data disk free space".into(),
                        "limits spaces".into(),
                        "釋放資料磁碟空間",
                    ),
                    LimitResource::DiskFloorUnseen => (
                        "worker_disk_floor_unseen",
                        "data disk free space".into(),
                        "limits spaces".into(),
                        "釋放資料磁碟空間",
                    ),
                };
                assert_eq!(error.details["reason"], JsonValue::String(reason.into()));
                assert_eq!(error.details["setting"], JsonValue::String(setting));
                assert!(
                    matches!(&error.details["command"], JsonValue::String(command) if command.contains(&action))
                );
                assert!(error.message.contains(remedy), "{resource:?}: {error:?}");
                for key in ["command", "inspectCommand"] {
                    let JsonValue::String(line) = &error.details[key] else {
                        panic!("{resource:?} {key} is not a string");
                    };
                    assert!(
                        uses_a_catalog_route(line),
                        "{resource:?} {key}: {line} names no catalog route"
                    );
                    assert!(error.message.contains(line), "{resource:?}: {line}");
                }
            }
        }
    }

    fn has_setting(argv: &[String], setting: &str) -> bool {
        argv.windows(2)
            .any(|pair| pair[0] == "-c" && pair[1] == setting)
    }

    /// The review argv carries the whole shared neuter list, so the
    /// second line holds for every review command on every platform.
    #[test]
    fn review_argv_carries_the_shared_neuter_list() {
        for args in [
            vec!["diff", "HEAD"],
            vec!["show", "HEAD"],
            vec!["log", "--oneline"],
            vec!["status", "--porcelain"],
            vec!["-c", "core.quotepath=false", "diff", "HEAD"],
        ] {
            let argv = review_git_argv(&args);
            for setting in DIRECT_GIT_NEUTER_SETTINGS {
                assert!(has_setting(&argv, setting), "{setting}: {argv:?}");
            }
        }
    }

    /// `show`, `log` and `whatchanged` show diffs too: no outside diff
    /// program and no text filter runs for them either.
    #[test]
    fn review_argv_disables_external_diff_and_textconv_where_diffs_show() {
        for subcommand in ["diff", "show", "log", "whatchanged"] {
            let argv = review_git_argv(&[subcommand, "HEAD", "--", "file"]);
            for flag in ["--no-ext-diff", "--no-textconv"] {
                let at = argv
                    .iter()
                    .position(|arg| arg == flag)
                    .unwrap_or_else(|| panic!("{subcommand}: {flag} present: {argv:?}"));
                let dash = argv
                    .iter()
                    .position(|arg| arg == "--")
                    .unwrap_or(argv.len());
                assert!(at < dash, "{subcommand}: {flag} before pathspecs: {argv:?}");
            }
        }
        for subcommand in ["status", "rev-parse", "cat-file", "ls-tree"] {
            let argv = review_git_argv(&[subcommand]);
            for flag in ["--no-ext-diff", "--no-textconv"] {
                assert!(
                    !argv.contains(&flag.to_string()),
                    "{subcommand}: no {flag}: {argv:?}"
                );
            }
        }
    }

    /// Every transport but the file one is shut in the one shared list,
    /// so a repository `url.*.insteadOf` cannot reach `core.gitProxy` or
    /// a network program on any direct path; the file transport stays.
    #[test]
    fn shared_neuter_list_shuts_every_transport_but_file() {
        for transport in ["git", "http", "https", "ssh", "ext"] {
            let pin = format!("protocol.{transport}.allow=never");
            assert!(
                DIRECT_GIT_NEUTER_SETTINGS.contains(&pin.as_str()),
                "{pin} missing: {DIRECT_GIT_NEUTER_SETTINGS:?}"
            );
        }
        assert!(
            !DIRECT_GIT_NEUTER_SETTINGS
                .iter()
                .any(|setting| setting.starts_with("protocol.file.allow")),
            "file transport stays open: {DIRECT_GIT_NEUTER_SETTINGS:?}"
        );
    }

    /// A caller `--ext-diff`/`--textconv` becomes its negation: past the
    /// review's own negations it would win (git is last-wins). Past `--`
    /// words are pathspecs and stay untouched.
    #[test]
    fn review_argv_converts_caller_diff_flags() {
        let argv = review_git_argv(&["diff", "--ext-diff", "--textconv", "HEAD"]);
        assert!(
            !argv.contains(&"--ext-diff".to_string()) && !argv.contains(&"--textconv".to_string()),
            "{argv:?}"
        );
        let argv = review_git_argv(&["diff", "HEAD", "--", "--textconv"]);
        assert_eq!(
            argv.iter()
                .filter(|word| word.as_str() == "--textconv")
                .count(),
            1,
            "{argv:?}"
        );
    }

    /// No pager program of the repository ever runs: `--no-pager`
    /// stands before the subcommand on every review command.
    #[test]
    fn review_argv_disables_the_pager_before_the_subcommand() {
        for args in [
            vec!["diff", "HEAD"],
            vec!["log", "--oneline"],
            vec!["status"],
        ] {
            let argv = review_git_argv(&args);
            let pager = argv
                .iter()
                .position(|arg| arg == "--no-pager")
                .expect("pager program off");
            let placed = argv
                .iter()
                .position(|arg| arg == args[0])
                .expect("subcommand placed");
            assert!(pager < placed, "{argv:?}");
        }
    }

    /// A flag-only word like `--version` keeps working: no pager
    /// flag is appended after it.
    #[test]
    fn review_argv_leaves_flag_only_words_alone() {
        let argv = review_git_argv(&["--version"]);
        assert!(!argv.contains(&"--no-pager".to_string()), "{argv:?}");
        assert_eq!(argv.last().unwrap(), "--version");
    }

    /// A leading option never hides the subcommand: the safety flags
    /// still land behind it.
    #[test]
    fn review_argv_finds_the_subcommand_past_leading_options() {
        let argv = review_git_argv(&["-c", "core.quotepath=false", "diff", "HEAD"]);
        assert!(argv.contains(&"--no-ext-diff".to_string()), "{argv:?}");
        assert!(argv.contains(&"--no-textconv".to_string()), "{argv:?}");
        let argv = review_git_argv(&["-C", "/tmp", "show", "HEAD"]);
        assert!(argv.contains(&"--no-ext-diff".to_string()), "{argv:?}");
        assert!(argv.contains(&"--no-textconv".to_string()), "{argv:?}");
    }

    #[test]
    fn subcommand_scan_skips_values_and_options() {
        assert_eq!(git_subcommand_at(&[]), 0);
        assert_eq!(git_subcommand_at(&["diff"]), 0);
        assert_eq!(git_subcommand_at(&["-c", "a=b", "diff"]), 2);
        assert_eq!(git_subcommand_at(&["-C", "/tmp", "show"]), 2);
        assert_eq!(git_subcommand_at(&["--git-dir", "/x", "status"]), 2);
        assert_eq!(git_subcommand_at(&["--git-dir=/x", "status"]), 1);
        assert_eq!(git_subcommand_at(&["--no-optional-locks", "status"]), 1);
        assert_eq!(git_subcommand_at(&["--no-replace-objects", "diff"]), 1);
        assert_eq!(git_subcommand_at(&["-c"]), 1);
    }
}

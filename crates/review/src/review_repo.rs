//! The one door a review or a repair reads git through.
//!
//! Git used to run inside the worker's repository, whose config, attributes,
//! index, refs and filters the worker can write; our code then read git's
//! text to find out what was shown. A review never asks the worker's git
//! anymore: it asks its own bare repository, which sees the worker's objects
//! read-only through `objects/info/alternates` and nothing else of the
//! worker's `.git`. The repository is made by hand (no template) with a
//! config we write; every call runs with an emptied environment (no system or
//! user config), `--no-replace-objects`, `--no-ext-diff --no-textconv`,
//! pinned attribute/ignore/mode settings and the file watcher and hooks off
//! (see [`review_git_argv`], the one argv builder this door widens rather
//! than replaces). Commits are named by full ids the host took from the
//! task's record, never by a ref of the worker.
//!
//! What changed comes from one list ([`ReviewRepo::changed`], parsed from
//! `diff-tree --raw -z` as bytes), never from reading a patch. Changes that
//! are not committed are read by the host itself and written as objects into
//! our repository without filters ([`ReviewRepo::commit_worktree`); from then
//! on they are a commit like any other.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use wefton_execution_ports::process::{
    GitInput, GitReader, GitRunOutput, GitRunPort, review_git_argv,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::filesystem::{EntryKind, FilesystemBoundary, FilesystemPort, ListedKind};

/// The empty tree, for readers that need one.
pub const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

/// The most `diff-tree --raw -z` bytes one changed list may hold: about
/// 600,000 entries.
const RAW_MAX_BYTES: u64 = 128 * 1024 * 1024;
/// The most entries one changed list may hold.
const RAW_MAX_ENTRIES: usize = 600_000;
/// Blob ids per `cat-file` batch call.
const PROBE_CHUNK: usize = 1000;
/// Where git itself looks for a zero byte.
const PROBE_BYTES: u64 = 8000;

/// The most tracked names a worktree commit reads (names only).
const WORKTREE_MAX_TRACKED: usize = 500_000;
/// The most worktree entries one host walk visits.
const WORKTREE_MAX_ENTRIES: usize = 200_000;
/// The most worktree bytes one host walk reads altogether.
const WORKTREE_MAX_BYTES: u64 = 64 * 1024 * 1024;
/// The most one worktree file may hold to join the excerpt commit.
const WORKTREE_FILE_MAX: u64 = 16 * 1024 * 1024;
/// Staged files per `hash-object` call.
const HASH_CHUNK: usize = 500;
/// The most a `gitdir:` pointer or `commondir` file may hold.
const GITDIR_MAX_BYTES: usize = 4096;
/// The most the worker's alternates list may hold.
const ALTERNATES_MAX_BYTES: usize = 1024 * 1024;
/// The most lines the worker's alternates list may hold.
const ALTERNATES_MAX_LINES: usize = 1024;

/// A batch header is at most a full object id, " blob ", a u64 and LF.
/// Missing delimiters must not turn the next blob into header bytes.
pub(crate) fn read_blob_header(
    reader: &mut impl std::io::BufRead,
    header: &mut Vec<u8>,
) -> std::io::Result<usize> {
    use std::io::{BufRead, Read};
    reader.take(64 + 6 + 20 + 1).read_until(b'\n', header)
}

fn fail(code: ErrorCode, message: String, reason: &str) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert("reason".to_string(), JsonValue::String(reason.to_string()));
    WeftonError {
        code,
        message,
        details,
    }
}

fn unavailable(detail: &str) -> WeftonError {
    let short: String = detail.chars().take(200).collect();
    fail(
        ErrorCode::IoError,
        format!("the review's git command cannot run ({short})"),
        "review_git_unavailable",
    )
}

fn failed(operation: &str, exit_code: i32) -> WeftonError {
    fail(
        ErrorCode::IoError,
        format!("the review's git {operation} failed with exit {exit_code}"),
        "review_git_failed",
    )
}

/// A full object id (40 or 64 hex digits, lowercase or not): the only form a
/// commit or blob name may take through this door. A ref of the worker never
/// passes here.
pub(crate) fn full_oid(value: &str) -> Option<String> {
    if !matches!(value.len(), 40 | 64) {
        return None;
    }
    if !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    Some(value.to_ascii_lowercase())
}

fn is_zero_oid(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|byte| byte == b'0')
}

/// The worker's object folders: `<git>/objects`, plus its common folder's
/// objects for a linked worktree, plus what its own alternates file lists.
/// `worker` is the worktree or the git folder itself. Every answer exists.
/// Whether `path` names a folder, through the host's own eyes: a folder
/// handle opens, so a broken link or a file answers no.
fn is_folder(fs: &dyn FilesystemPort, path: &Path) -> bool {
    crate::review_copy::base_manifest::open_directory(fs, path).is_ok()
}

fn worker_object_dirs(fs: &dyn FilesystemPort, worker: &Path) -> Result<Vec<PathBuf>, WeftonError> {
    let err = || unavailable("the worker's objects cannot be found");
    // Through any link first: acquiring refuses a link itself.
    let worker = fs.real_path(worker).map_err(|_| err())?;
    let worker = worker.as_path();
    let work = crate::review_copy::base_manifest::open_directory(fs, worker).map_err(|_| err())?;
    // The git folder: `.git` beside the worktree, a `gitdir:` pointer, or
    // the worktree itself when bare. A link answers through its real path,
    // as git itself would open it.
    let dot_git = worker.join(".git");
    let git_dir = match fs.real_path(&dot_git) {
        Ok(resolved) if is_folder(fs, &resolved) => resolved,
        Ok(resolved) => {
            let parent = resolved.parent().ok_or_else(err)?;
            let name = resolved.file_name().ok_or_else(err)?;
            let folder =
                crate::review_copy::base_manifest::open_directory(fs, parent).map_err(|_| err())?;
            let text = folder
                .read_bounded(Path::new(name), GITDIR_MAX_BYTES)
                .map_err(|_| err())?;
            let text = String::from_utf8_lossy(&text);
            let target = text
                .strip_prefix("gitdir:")
                .map(str::trim)
                .filter(|target| !target.is_empty())
                .ok_or_else(err)?;
            let target = PathBuf::from(target);
            if target.is_absolute() {
                target
            } else {
                worker.join(target)
            }
        }
        Err(_) => {
            let head = work
                .stat(Path::new("HEAD"))
                .map_err(|_| err())?
                .is_some_and(|id| id.kind == EntryKind::File);
            let objects = work
                .stat(Path::new("objects"))
                .map_err(|_| err())?
                .is_some_and(|id| id.kind == EntryKind::Directory);
            if head && objects {
                worker.to_path_buf()
            } else {
                return Err(err());
            }
        }
    };
    if !is_folder(fs, &git_dir) {
        return Err(err());
    }
    let git = crate::review_copy::base_manifest::open_directory(fs, &git_dir).map_err(|_| err())?;
    let mut dirs = Vec::new();
    // A linked worktree's admin folder holds no objects of its own (git never
    // creates objects/ there); its objects join below through commondir. A
    // plain or bare repository still contributes its own objects folder.
    let direct = git_dir.join("objects");
    if is_folder(fs, &direct) {
        dirs.push(direct);
    }
    // A linked worktree keeps its objects with the main repository.
    if let Ok(text) = git.read_bounded(Path::new("commondir"), GITDIR_MAX_BYTES)
        && let Some(common) = String::from_utf8_lossy(&text)
            .lines()
            .next()
            .map(str::trim)
            .filter(|line| !line.is_empty())
    {
        let common = PathBuf::from(common);
        let common = if common.is_absolute() {
            common
        } else {
            git_dir.join(common)
        };
        dirs.push(common.join("objects"));
    }
    let alternates_file = Path::new("objects").join("info").join("alternates");
    if let Ok(text) = git.read_bounded(&alternates_file, ALTERNATES_MAX_BYTES) {
        // A bounded read cuts without failing: cut past a line break is
        // an over-long file, refused.
        let cut =
            text.len() == ALTERNATES_MAX_BYTES && !text.last().is_some_and(|byte| *byte == b'\n');
        if cut {
            return Err(err());
        }
        let text = String::from_utf8_lossy(&text);
        let mut nested = Vec::new();
        for line in text.lines().take(ALTERNATES_MAX_LINES + 1) {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let path = PathBuf::from(line);
            // A missing alternate is skipped, as git itself skips it.
            let path = if path.is_absolute() {
                path
            } else {
                git_dir.join("objects").join(path)
            };
            if is_folder(fs, &path) {
                nested.push(path);
            }
        }
        if nested.len() > ALTERNATES_MAX_LINES {
            return Err(err());
        }
        dirs.extend(nested);
    }
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for dir in dirs {
        if !is_folder(fs, &dir) {
            return Err(err());
        }
        // Canonicalized when possible, so the sandbox shows the same folder
        // git opens; otherwise the spelled path.
        let real = fs.real_path(&dir).unwrap_or(dir);
        if seen.insert(real.clone()) {
            out.push(real);
        }
    }
    if out.is_empty() {
        return Err(err());
    }
    Ok(out)
}

/// Our config: bare, and every setting that could start a program or skew
/// what is shown pinned. The per-call `-c` settings say the same; the file
/// holds for readers that do not take argv.
fn our_config() -> String {
    let mut config = String::from("[core]\n\trepositoryformatversion = 0\n\tbare = true\n");
    #[cfg(unix)]
    config.push_str("\thooksPath = /dev/null\n");
    config.push_str(
        "\tfsmonitor = false\n\
         \tsshCommand = false\n\
         \taskPass = false\n\
         \tpager = cat\n\
         \teditor = false\n\
         \tlongpaths = true\n\
         \tattributesFile = /dev/null\n\
         \texcludesFile = /dev/null\n\
         \tautocrlf = false\n\
         [protocol]\n\
         \tallow = never\n\
         [diff]\n\
         \tnoprefix = false\n\
         [gpg]\n\
         \tprogram = false\n\
         [credential]\n\
         \thelper =\n\
         [commit]\n\
         \tgpgsign = false\n\
         [maintenance]\n\
         \tauto = false\n\
         [gc]\n\
         \tauto = 0\n",
    );
    config
}

/// A bare repository of ours: made by hand in our private folder, seeing the
/// worker's objects read-only and nothing else of the worker's `.git`.
pub struct ReviewRepo {
    dir: PathBuf,
    alternates: Vec<PathBuf>,
    /// Held while the repository stands: only wefton fills it, so git in
    /// it runs directly instead of sandboxed (no agent ever writes here).
    _filling: Option<Box<dyn std::any::Any>>,
}

impl ReviewRepo {
    /// Make (or remake) our repository at `dir` for `worker` (its worktree or
    /// git folder), through `fs`: the worker's objects are found without the
    /// process's own eyes, and our folders and files are written without
    /// them too. Anything already at `dir` is removed first: what stands
    /// there afterwards is ours alone.
    pub fn create(fs: &dyn FilesystemPort, dir: &Path, worker: &Path) -> Result<Self, WeftonError> {
        Self::create_inner(None, fs, dir, worker)
    }

    /// [`create`], telling `git` that wefton alone fills the folder, so its
    /// calls run directly instead of sandboxed.
    pub fn create_with_git(
        git: &dyn GitRunPort,
        fs: &dyn FilesystemPort,
        dir: &Path,
        worker: &Path,
    ) -> Result<Self, WeftonError> {
        Self::create_inner(Some(git), fs, dir, worker)
    }

    fn create_inner(
        git: Option<&dyn GitRunPort>,
        fs: &dyn FilesystemPort,
        dir: &Path,
        worker: &Path,
    ) -> Result<Self, WeftonError> {
        let alternates = worker_object_dirs(fs, worker)?;
        let err = || unavailable("the review's repository cannot be made");
        let name = dir.file_name().ok_or_else(err)?.to_os_string();
        // Through any link first: acquiring refuses a link itself. Our
        // folder is named below the resolved parent from here on.
        let resolved = fs
            .real_path(dir.parent().ok_or_else(err)?)
            .map_err(|_| err())?;
        let dir = resolved.join(&name);
        let parent =
            crate::review_copy::base_manifest::open_directory(fs, &resolved).map_err(|_| err())?;
        if parent.stat(Path::new(&name)).map_err(|_| err())?.is_some() {
            parent.remove_tree(Path::new(&name)).map_err(|_| err())?;
        }
        parent
            .create_directory(Path::new(&name))
            .map_err(|_| err())?;
        Self::fill(git, fs, &dir, alternates)
    }

    /// Fill our repository into `dir`, claimed empty by the caller: no
    /// removal runs here, so making a scoped repository never consumes a
    /// removal armed for something else.
    fn fill(
        git: Option<&dyn GitRunPort>,
        fs: &dyn FilesystemPort,
        dir: &Path,
        alternates: Vec<PathBuf>,
    ) -> Result<Self, WeftonError> {
        let err = || unavailable("the review's repository cannot be made");
        // Ours alone from the empty folder on: registered before anything
        // is written, held for the whole life below.
        let filling = git.and_then(|git| git.filling_folder(dir).ok());
        let repo = crate::review_copy::base_manifest::open_directory(fs, dir).map_err(|_| err())?;
        for sub in ["objects", "refs"] {
            repo.create_directory(Path::new(sub)).map_err(|_| err())?;
        }
        for sub in ["objects/info", "refs/heads", "refs/tags", "wt", "stage"] {
            repo.create_directory(Path::new(sub)).map_err(|_| err())?;
        }
        // A folder of ours alone: its HEAD only has to be a well-formed name.
        let head = wefton_feature_ports::main_ref::effective_main_ref(None)?;
        repo.create_file(
            Path::new("HEAD"),
            format!("ref: {head}\n").as_bytes(),
            0o644,
        )
        .map_err(|_| err())?;
        repo.create_file(Path::new("config"), our_config().as_bytes(), 0o644)
            .map_err(|_| err())?;
        let mut lines = String::new();
        for objects in &alternates {
            lines.push_str(&objects.to_string_lossy());
            lines.push('\n');
        }
        repo.create_file(
            &Path::new("objects").join("info").join("alternates"),
            lines.as_bytes(),
            0o644,
        )
        .map_err(|_| err())?;
        Ok(Self {
            dir: dir.to_path_buf(),
            alternates,
            _filling: filling,
        })
    }

    /// Our repository's folder: the only cwd our git calls start in.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    #[cfg(test)]
    pub(crate) fn test_repo() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        // Nowhere real: argv and environment only, never run. The tests that
        // need a real folder live in `tests/`.
        let dir = PathBuf::from(format!(
            "review-repo-test-{}",
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        Self {
            dir,
            alternates: Vec::new(),
            _filling: None,
        }
    }

    /// The whole environment of our git calls: pins only, nothing read
    /// from the process. No `PATH`: the runner finds git itself (the
    /// confined spawn on Linux, the inherited path inside the Windows
    /// runner), as with the empty environments review git already runs
    /// under; the worker's objects are named so the sandbox can show them
    /// read-only.
    pub fn env(&self) -> BTreeMap<String, String> {
        let mut env = BTreeMap::new();
        for (key, value) in [
            ("HOME", "/nonexistent"),
            ("XDG_CONFIG_HOME", "/nonexistent"),
            ("GIT_CONFIG_NOSYSTEM", "1"),
            ("GIT_CONFIG_GLOBAL", "/dev/null"),
            ("GIT_CONFIG_SYSTEM", "/dev/null"),
            ("GIT_ATTR_NOSYSTEM", "1"),
            ("GIT_TEMPLATE_DIR", ""),
            ("GIT_TERMINAL_PROMPT", "0"),
        ] {
            env.insert(key.to_string(), value.to_string());
        }
        #[cfg(windows)]
        let separator = ";";
        #[cfg(not(windows))]
        let separator = ":";
        let alternates: Vec<String> = self
            .alternates
            .iter()
            .map(|dir| dir.to_string_lossy().into_owned())
            .collect();
        env.insert(
            "GIT_ALTERNATE_OBJECT_DIRECTORIES".to_string(),
            alternates.join(separator),
        );
        wefton_contracts::child_env::git_message_locale(&mut env);
        env
    }

    /// The argv for `args` through the one function.
    pub fn argv(&self, args: &[&str]) -> Vec<String> {
        review_git_argv(args)
    }

    /// Run git in our repository. The runner's failure is an error; the exit
    /// code is the caller's to judge (a quiet diff speaks through it).
    pub fn run(
        &self,
        git: &dyn GitRunPort,
        args: &[&str],
        input: Option<&[u8]>,
    ) -> Result<GitRunOutput, WeftonError> {
        // Our repository is made by wefton alone; no project row names it.
        let made = wefton_foundation::git_repo::GitRepo::wefton_made();
        git.run_git(&self.dir, &review_git_argv(args), &self.env(), input, &made)
            .map_err(|error| unavailable(&error.message))
    }

    /// Run git in our repository and take its output, or fail on any other
    /// exit code.
    pub fn output(
        &self,
        git: &dyn GitRunPort,
        args: &[&str],
        input: Option<&[u8]>,
    ) -> Result<Vec<u8>, WeftonError> {
        let command = args.first().copied().unwrap_or("review-git");
        let output = self.run(git, args, input)?;
        if output.exit_code != 0 {
            return Err(failed(command, output.exit_code));
        }
        Ok(output.stdout)
    }

    /// Stream git's output in our repository to `read`, or fail on any other
    /// exit code. The reader's own refusal passes through in its own words.
    pub fn stream(
        &self,
        git: &dyn GitRunPort,
        args: &[&str],
        input: Option<&mut GitInput<'_>>,
        read: &mut GitReader<'_>,
    ) -> Result<(), WeftonError> {
        let command = args.first().copied().unwrap_or("review-git");
        let mut refused = None;
        // Our repository is made by wefton alone; no project row names it.
        let made = wefton_foundation::git_repo::GitRepo::wefton_made();
        let output = git.read_git(
            &self.dir,
            &review_git_argv(args),
            &self.env(),
            input,
            &mut |out| read(out).inspect_err(|error| refused = Some(error.clone())),
            &made,
        );
        match output {
            Ok(output) if output.exit_code == 0 => Ok(()),
            Ok(output) => Err(failed(command, output.exit_code)),
            Err(error) if refused.as_ref() == Some(&error) => Err(error),
            Err(error) => Err(unavailable(&error.message)),
        }
    }
}

/// Our repository in a fresh exclusive folder below `parent` (the data
/// folder), removed again when dropped: for calls without a review envelope
/// of their own.
pub struct ScopedReviewRepo {
    repo: ReviewRepo,
    /// Our data folder, held so the drop below removes our own trust
    /// folder through the port instead of the process's own calls.
    parent: Box<dyn FilesystemBoundary>,
    /// `review-trust/<name>` below the data folder.
    rel: PathBuf,
}

impl ScopedReviewRepo {
    pub fn create(
        fs: &dyn FilesystemPort,
        parent: &Path,
        worker: &Path,
    ) -> Result<Self, WeftonError> {
        Self::create_inner(None, fs, parent, worker)
    }

    /// [`create`], telling `git` that wefton alone fills the folder, so its
    /// calls run directly instead of sandboxed.
    pub fn create_with_git(
        git: &dyn GitRunPort,
        fs: &dyn FilesystemPort,
        parent: &Path,
        worker: &Path,
    ) -> Result<Self, WeftonError> {
        Self::create_inner(Some(git), fs, parent, worker)
    }

    fn create_inner(
        git: Option<&dyn GitRunPort>,
        fs: &dyn FilesystemPort,
        parent: &Path,
        worker: &Path,
    ) -> Result<Self, WeftonError> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let err = || unavailable("the review's repository cannot be made");
        // Through any link first: acquiring refuses a link itself.
        let parent = fs.real_path(parent).map_err(|_| err())?;
        let folder =
            crate::review_copy::base_manifest::open_directory(fs, &parent).map_err(|_| err())?;
        // `review-trust` below the data folder, made once; a file there
        // refuses, never reused.
        if folder
            .stat(Path::new("review-trust"))
            .map_err(|_| err())?
            .is_none()
        {
            folder
                .create_private_directory(Path::new("review-trust"))
                .map_err(|_| err())?;
        }
        // The worker's objects first: nothing is claimed when they cannot
        // be found.
        let alternates = worker_object_dirs(fs, worker)?;
        for _ in 0..100 {
            // The counter alone names it: a stale folder of a dead process
            // answers "taken" and is never reused.
            let name = format!("trust-{}", NEXT.fetch_add(1, Ordering::SeqCst));
            // Exclusive: a stale folder of a dead process never gets reused.
            let rel = Path::new("review-trust").join(&name);
            if folder.create_private_directory(&rel).is_err() {
                continue;
            }
            let dir = parent.join("review-trust").join(name);
            // Fill, never remake: no removal runs, so a removal armed for
            // something else is never consumed here. An empty claimed
            // folder stays behind on failure, as before.
            let repo = ReviewRepo::fill(git, fs, &dir, alternates)?;
            return Ok(Self {
                repo,
                parent: folder,
                rel,
            });
        }
        Err(err())
    }

    pub fn repo(&self) -> &ReviewRepo {
        &self.repo
    }
}

impl Drop for ScopedReviewRepo {
    fn drop(&mut self) {
        // Our own just-made folder, removed through the held data folder.
        let _ = self.parent.remove_tree(&self.rel);
    }
}

/// One entry of what changed between two commits: modes, ids, status and the
/// name in bytes. Parsed from `diff-tree --raw -z`, never from a patch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedEntry {
    pub old_mode: String,
    pub new_mode: String,
    pub old_id: String,
    pub new_id: String,
    /// `A`, `D`, `M` or `T` (renames are split into `D` + `A`).
    pub status: u8,
    pub path: Vec<u8>,
}

impl ChangedEntry {
    /// A submodule on either side: an entry like others, with the old and
    /// the new id, never fetched and never crashing.
    pub fn is_submodule(&self) -> bool {
        self.old_mode == "160000" || self.new_mode == "160000"
    }

    /// The side that holds content, if any: the new id, or the old one when
    /// deleted. `None` for a submodule or when both sides are empty.
    pub fn content_id(&self) -> Option<&str> {
        if self.is_submodule() {
            return None;
        }
        if is_zero_oid(&self.new_id) {
            if is_zero_oid(&self.old_id) {
                return None;
            }
            return Some(&self.old_id);
        }
        Some(&self.new_id)
    }
}

fn parse_changed(raw: &[u8]) -> Result<Vec<ChangedEntry>, WeftonError> {
    let corrupt = || {
        fail(
            ErrorCode::IoError,
            "the review's changed list cannot be read".to_string(),
            "review_changed_list_unavailable",
        )
    };
    let mut entries = Vec::new();
    let mut fields: Vec<&[u8]> = raw.split(|byte| *byte == 0).collect();
    if fields.last().is_some_and(|field| field.is_empty()) {
        fields.pop();
    }
    if !fields.len().is_multiple_of(2) {
        return Err(corrupt());
    }
    for pair in fields.as_chunks::<2>().0 {
        let (header, path) = (pair[0], pair[1]);
        if entries.len() >= RAW_MAX_ENTRIES {
            return Err(corrupt());
        }
        let header = std::str::from_utf8(header).map_err(|_| corrupt())?;
        let header = header.strip_prefix(':').ok_or_else(corrupt)?;
        let words: Vec<&str> = header.split(' ').collect();
        let [old_mode, new_mode, old_id, new_id, status] = words[..] else {
            return Err(corrupt());
        };
        if !matches!(old_mode.len(), 6) || !matches!(new_mode.len(), 6) {
            return Err(corrupt());
        }
        for mode in [old_mode, new_mode] {
            if !mode.bytes().all(|byte| matches!(byte, b'0'..=b'7')) {
                return Err(corrupt());
            }
        }
        for id in [old_id, new_id] {
            if full_oid(id).is_none() && !is_zero_oid(id) {
                return Err(corrupt());
            }
        }
        // Renames never appear (`--no-renames` splits them); anything else
        // than a plain status fails closed.
        if !matches!(status, "A" | "D" | "M" | "T") {
            return Err(corrupt());
        }
        if path.is_empty() || path.contains(&0) {
            return Err(corrupt());
        }
        entries.push(ChangedEntry {
            old_mode: old_mode.to_string(),
            new_mode: new_mode.to_string(),
            old_id: old_id.to_string(),
            new_id: new_id.to_string(),
            status: status.as_bytes()[0],
            path: path.to_vec(),
        });
    }
    Ok(entries)
}

/// What the host knows of one blob: its size and whether its start holds no
/// zero byte (judged from the content itself, never from an attribute).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlobFact {
    pub size: u64,
    pub text: bool,
}

/// Attributes are read from the empty tree instead of any `.gitattributes`:
/// the value is the empty tree's id (SHA-1; on a SHA-256 repository it
/// resolves to nothing, and git then uses the empty tree too). Our
/// repository also has no `info/attributes` file, so git's own look at the
/// content decides what is binary.
pub(crate) const ATTR_TREE_SETTING: &str = "attr.tree=4b825dc642cb6eb9a060e54bf8d69288fbee4904";

impl ReviewRepo {
    /// What changed between two commits of ours to read: full ids only, one
    /// entry per file with mode, id, status and name in bytes. The same
    /// `diff` the packet comes from, with `--raw -z`: section i of the patch
    /// belongs to entry i.
    pub fn changed(
        &self,
        git: &dyn GitRunPort,
        base: &str,
        tip: &str,
    ) -> Result<Vec<ChangedEntry>, WeftonError> {
        let (Some(base), Some(tip)) = (full_oid(base), full_oid(tip)) else {
            return Err(fail(
                ErrorCode::IntegrityFailure,
                "a review names commits by full ids, never by a ref".to_string(),
                "review_commit_not_an_id",
            ));
        };
        let mut raw = Vec::new();
        self.stream(
            git,
            &[
                "-c",
                ATTR_TREE_SETTING,
                "diff",
                "--raw",
                "-z",
                "--no-abbrev",
                "--no-renames",
                &base,
                &tip,
                "--",
            ],
            None,
            &mut |out| {
                use std::io::Read;
                out.take(RAW_MAX_BYTES + 1)
                    .read_to_end(&mut raw)
                    .map_err(|_| unavailable("the review's changed list cannot be read"))?;
                if raw.len() as u64 > RAW_MAX_BYTES {
                    return Err(unavailable("the review's changed list is too large"));
                }
                Ok(())
            },
        )
        .map_err(|_| {
            fail(
                ErrorCode::IoError,
                "the review's changed list cannot be read".to_string(),
                "review_changed_list_unavailable",
            )
        })?;
        parse_changed(&raw)
    }

    /// The size and text-ness of blobs by full id: one `cat-file --batch -Z`
    /// per chunk, NUL-delimited both ways so no name can desynchronize it
    /// (only ids cross here, never names). Strict: every answer must name
    /// its question, be a blob, and arrive exactly once.
    pub fn probe(
        &self,
        git: &dyn GitRunPort,
        ids: &[String],
    ) -> Result<Vec<BlobFact>, WeftonError> {
        let corrupt = || {
            fail(
                ErrorCode::IoError,
                "the review's blob probe cannot be read".to_string(),
                "review_blob_probe_unavailable",
            )
        };
        for id in ids {
            if full_oid(id).is_none() {
                return Err(corrupt());
            }
        }
        let mut facts = Vec::with_capacity(ids.len());
        for group in ids.chunks(PROBE_CHUNK) {
            // Plain line framing, no `-Z` (older git has none): every
            // request is a validated id, so no request and no header can
            // hold a line break; the content itself is size-driven.
            let mut request = Vec::new();
            for id in group {
                request.extend_from_slice(id.as_bytes());
                request.push(b'\n');
            }
            let mut input = request.as_slice();
            let mut found = Vec::new();
            self.stream(
                git,
                &["cat-file", "--batch", "--buffer"],
                Some(&mut input),
                &mut |out| {
                    use std::io::Read;
                    let mut blobs = std::io::BufReader::with_capacity(64 * 1024, out);
                    for id in group {
                        let mut header = Vec::new();
                        read_blob_header(&mut blobs, &mut header).map_err(|_| corrupt())?;
                        if header.pop() != Some(b'\n') {
                            return Err(corrupt());
                        }
                        let header = std::str::from_utf8(&header).map_err(|_| corrupt())?;
                        let mut words = header.split(' ');
                        let (Some(answer), Some(kind), Some(size)) =
                            (words.next(), words.next(), words.next())
                        else {
                            return Err(corrupt());
                        };
                        if words.next().is_some() || answer != *id || kind != "blob" {
                            return Err(corrupt());
                        }
                        let size: u64 = size.parse().map_err(|_| corrupt())?;
                        let mut start = Vec::new();
                        (&mut blobs)
                            .take(size.min(PROBE_BYTES))
                            .read_to_end(&mut start)
                            .map_err(|_| corrupt())?;
                        if start.len() as u64 != size.min(PROBE_BYTES) {
                            return Err(corrupt());
                        }
                        let skip = size - start.len() as u64 + 1;
                        let skipped =
                            std::io::copy(&mut (&mut blobs).take(skip), &mut std::io::sink())
                                .map_err(|_| corrupt())?;
                        if skipped != skip {
                            return Err(corrupt());
                        }
                        found.push(BlobFact {
                            size,
                            text: !start.contains(&0),
                        });
                    }
                    let mut rest = [0_u8; 1];
                    match blobs.read(&mut rest) {
                        Ok(0) => Ok(()),
                        _ => Err(corrupt()),
                    }
                },
            )?;
            if found.len() != group.len() {
                return Err(corrupt());
            }
            facts.extend(found);
        }
        Ok(facts)
    }

    /// This environment plus `extra` entries (index file, identity): for the
    /// calls that need one more variable.
    pub fn env_with(&self, extra: &[(&str, &str)]) -> BTreeMap<String, String> {
        let mut env = self.env();
        for (key, value) in extra {
            env.insert((*key).to_string(), (*value).to_string());
        }
        env
    }

    /// Run git in our repository with `env`: for the calls that need one
    /// more variable than [`ReviewRepo::env`].
    pub fn run_env(
        &self,
        git: &dyn GitRunPort,
        args: &[&str],
        input: Option<&[u8]>,
        env: &BTreeMap<String, String>,
    ) -> Result<GitRunOutput, WeftonError> {
        // Our repository is made by wefton alone; no project row names it.
        let made = wefton_foundation::git_repo::GitRepo::wefton_made();
        git.run_git(&self.dir, &review_git_argv(args), env, input, &made)
            .map_err(|error| unavailable(&error.message))
    }
}

/// What the host found uncommitted in a worktree, as a commit of ours.
pub struct WorktreeCommit {
    pub oid: String,
    /// Tracked submodule paths in bytes: named, never read.
    pub submodules: Vec<Vec<u8>>,
    /// Changed, added or deleted tracked files in it.
    pub files: usize,
}

/// One tracked path of the head commit.
struct Tracked {
    mode: String,
    oid: String,
    size: u64,
}

/// The tracked paths of `head` (ours to read): names only, or with mode, id
/// and size. `None` when they cannot be had.
fn tracked_paths(
    repo: &ReviewRepo,
    git: &dyn GitRunPort,
    head: &str,
    full: bool,
) -> Option<BTreeMap<Vec<u8>, Tracked>> {
    let mut args = vec!["ls-tree", "-r", "-z", "--full-tree"];
    if full {
        args.push("-l");
    } else {
        args.push("--name-only");
    }
    args.extend([head, "--"]);
    let output = repo.run(git, &args, None).ok()?;
    if output.exit_code != 0 || output.stdout.len() > 64 * 1024 * 1024 {
        return None;
    }
    let mut tracked = BTreeMap::new();
    if !full {
        for name in output.stdout.split(|byte| *byte == 0) {
            if name.is_empty() {
                continue;
            }
            if tracked.len() >= WORKTREE_MAX_TRACKED {
                return None;
            }
            tracked.insert(
                name.to_vec(),
                Tracked {
                    mode: String::new(),
                    oid: String::new(),
                    size: 0,
                },
            );
        }
        return Some(tracked);
    }
    for record in output.stdout.split(|byte| *byte == 0) {
        if record.is_empty() {
            continue;
        }
        if tracked.len() >= WORKTREE_MAX_TRACKED {
            return None;
        }
        let tab = record.iter().position(|byte| *byte == b'\t')?;
        let header = std::str::from_utf8(&record[..tab]).ok()?;
        let mut words = header.split_ascii_whitespace();
        let (Some(mode), Some(_), Some(oid), Some(size)) =
            (words.next(), words.next(), words.next(), words.next())
        else {
            return None;
        };
        if words.next().is_some() || full_oid(oid).is_none() {
            return None;
        }
        // A submodule answers `-` for its size, like everywhere.
        let size = if mode == "160000" && size == "-" {
            0
        } else {
            size.parse().ok()?
        };
        tracked.insert(
            record[tab + 1..].to_vec(),
            Tracked {
                mode: mode.to_string(),
                oid: oid.to_string(),
                size,
            },
        );
    }
    Some(tracked)
}

/// A relative path in bytes, components joined with `/`. Anything but
/// plain names refuses: the walk skips it, as it skips a name it cannot
/// spell.
fn rel_bytes(rel: &Path) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    for part in rel.components() {
        let std::path::Component::Normal(part) = part else {
            return None;
        };
        if !out.is_empty() {
            out.push(b'/');
        }
        out.extend_from_slice(part.as_encoded_bytes());
    }
    if out.is_empty() {
        return None;
    }
    Some(out)
}

/// Whether a listed name is one plain name: no folders, no parent hops, so
/// joining it cannot escape the listed folder.
fn is_plain_name(name: &Path) -> bool {
    let mut parts = name.components();
    matches!(parts.next(), Some(std::path::Component::Normal(_))) && parts.next().is_none()
}

impl ReviewRepo {
    /// The worktree's tracked changes as a commit of ours: the host reads
    /// every file itself (one open handle per file, links never followed)
    /// and writes the bytes as objects without filters; from then on the
    /// uncommitted changes are a commit like any other. Untracked files are
    /// not part of it, as with the worktree diff it replaces.
    ///
    /// `None` means unknown (caps exceeded, nothing readable): the caller
    /// goes on without an excerpt, or counts the worktree as changed. What
    /// verdicts read never depends on it.
    pub fn commit_worktree(
        &self,
        git: &dyn GitRunPort,
        fs: &dyn FilesystemPort,
        head: &str,
        worktree: &Path,
    ) -> Result<Option<WorktreeCommit>, WeftonError> {
        let Some(head) = full_oid(head) else {
            return Ok(None);
        };
        let Some(tracked) = tracked_paths(self, git, &head, true) else {
            return Ok(None);
        };
        // Our stage and index, removed again whatever happens below. The
        // scrubber holds our own folder, so no process call is needed.
        struct Scrub {
            repo: Box<dyn FilesystemBoundary>,
        }
        impl Drop for Scrub {
            fn drop(&mut self) {
                let _ = self.repo.remove_tree(Path::new("stage"));
                let _ = self.repo.remove_link(Path::new("index.tmp"));
                let _ = self.repo.create_directory(Path::new("stage"));
            }
        }
        let _scrub = Scrub {
            repo: crate::review_copy::base_manifest::open_directory(fs, &self.dir)
                .map_err(|_| unavailable("stage"))?,
        };
        // Missing already, or junk from a dead run: cleared or not there.
        let _ = _scrub.repo.remove_tree(Path::new("stage"));
        _scrub
            .repo
            .create_directory(Path::new("stage"))
            .map_err(|_| unavailable("stage"))?;
        let stage = crate::review_copy::base_manifest::open_directory(fs, &self.dir.join("stage"))
            .map_err(|_| unavailable("stage"))?;

        // The host walk: every worktree entry at or below a tracked path.
        struct ReadFile {
            rel: Vec<u8>,
            content: Vec<u8>,
            mode: String,
        }
        let mut seen: BTreeSet<Vec<u8>> = BTreeSet::new();
        let mut changed: Vec<ReadFile> = Vec::new();
        let mut deleted: Vec<Vec<u8>> = Vec::new();
        let mut submodules: Vec<Vec<u8>> = Vec::new();
        let mut bytes: u64 = 0;
        let mut entries: usize = 0;
        let below_tracked = |dir: &[u8]| {
            let mut prefix = dir.to_vec();
            prefix.push(b'/');
            tracked
                .range::<Vec<u8>, _>(prefix.clone()..)
                .next()
                .is_some_and(|(name, _)| name.starts_with(&prefix))
        };
        // Through any link first: acquiring refuses a link itself.
        let worktree = fs.real_path(worktree).map_err(|_| unavailable("walk"))?;
        let work = crate::review_copy::base_manifest::open_directory(fs, &worktree)
            .map_err(|_| unavailable("walk"))?;
        let mut stack = vec![PathBuf::new()];
        while let Some(dir) = stack.pop() {
            let listing = work.list_entries(&dir).map_err(|_| unavailable("walk"))?;
            for entry in listing {
                entries += 1;
                if entries > WORKTREE_MAX_ENTRIES || bytes > WORKTREE_MAX_BYTES {
                    return Ok(None);
                }
                if !is_plain_name(&entry.name) {
                    return Err(unavailable("walk"));
                }
                let child = dir.join(&entry.name);
                let Some(rel) = rel_bytes(&child) else {
                    continue;
                };
                if rel == b".git" || rel.starts_with(b".git/") {
                    continue;
                }
                // A checked-out gitlink is a directory. Never descend into
                // it or stage it as a deleted regular file.
                if tracked.get(&rel).is_some_and(|want| want.mode == "160000") {
                    seen.insert(rel.clone());
                    submodules.push(rel);
                    continue;
                }
                if entry.kind == ListedKind::Directory {
                    if tracked.contains_key(&rel) {
                        // A directory where the commit has a file: deleted.
                        seen.insert(rel.clone());
                        deleted.push(rel.clone());
                    }
                    if below_tracked(&rel) {
                        stack.push(child);
                    }
                    continue;
                }
                let Some(want) = tracked.get(&rel) else {
                    continue;
                };
                seen.insert(rel.clone());
                if entry.kind == ListedKind::Symlink {
                    let target = work
                        .read_link(&child)
                        .map_err(|_| unavailable("walk"))?
                        .ok_or_else(|| unavailable("walk"))?;
                    let target = target.as_os_str().as_encoded_bytes().to_vec();
                    bytes += target.len() as u64;
                    if bytes > WORKTREE_MAX_BYTES {
                        return Ok(None);
                    }
                    changed.push(ReadFile {
                        rel,
                        content: target,
                        mode: "120000".to_string(),
                    });
                    continue;
                }
                // What is checked is what is used: the read and the mode
                // both name the identity the stat just saw.
                let identity = work.stat(&child).map_err(|_| unavailable("walk"))?;
                let Some(identity) = identity else {
                    // Gone, or no file or folder (a fifo, socket, device):
                    // deleted where the commit has a file, and never opened
                    // (a fifo would hang git).
                    deleted.push(rel);
                    continue;
                };
                if identity.kind != EntryKind::File {
                    deleted.push(rel);
                    continue;
                }
                let content = work
                    .read_bounded(&child, WORKTREE_FILE_MAX as usize + 1)
                    .map_err(|_| unavailable("walk"))?;
                if content.len() as u64 > WORKTREE_FILE_MAX {
                    return Ok(None);
                }
                bytes += content.len() as u64;
                if bytes > WORKTREE_MAX_BYTES {
                    return Ok(None);
                }
                // The port's own mode bit; where it has none the head mode
                // stands, so no mode change is ever shown there.
                #[cfg(unix)]
                let mode = match work.file_mode(&child, &identity) {
                    Ok(bits) if bits & 0o111 != 0 => "100755".to_string(),
                    Ok(_) => "100644".to_string(),
                    Err(error) if error.code == ErrorCode::Unsupported => want.mode.clone(),
                    Err(_) => return Err(unavailable("walk")),
                };
                #[cfg(not(unix))]
                let mode = want.mode.clone();
                changed.push(ReadFile { rel, content, mode });
            }
        }
        // Tracked but never seen: the walk finished, so they are gone. (A
        // directory where the commit has a file is seen and deleted above.)
        let mut updates: Vec<ReadFile> = Vec::new();
        for (rel, want) in &tracked {
            if seen.contains(rel) {
                continue;
            }
            if want.mode == "160000" {
                submodules.push(rel.clone());
                continue;
            }
            deleted.push(rel.clone());
        }

        // Which of the read files really differ: their head blobs, one batch.
        // The listed sizes bound the fetch before a single blob is read.
        let mut oids: Vec<String> = Vec::new();
        let mut listed: u64 = 0;
        for read in &changed {
            let want = tracked.get(&read.rel).ok_or_else(|| unavailable("walk"))?;
            listed = listed.saturating_add(want.size);
            if listed > WORKTREE_MAX_BYTES {
                return Ok(None);
            }
            oids.push(want.oid.clone());
        }
        if !oids.is_empty() {
            // Plain line framing, no `-Z` (older git has none): every
            // request is a listed id, so no request and no header can
            // hold a line break; the content itself is size-driven.
            let mut request = Vec::new();
            for id in &oids {
                request.extend_from_slice(id.as_bytes());
                request.push(b'\n');
            }
            let mut input = request.as_slice();
            let mut blobs: Vec<Vec<u8>> = Vec::new();
            let ok = self
                .stream(
                    git,
                    &["cat-file", "--batch", "--buffer"],
                    Some(&mut input),
                    &mut |out| {
                        use std::io::Read;
                        let mut blobs_in = std::io::BufReader::with_capacity(64 * 1024, out);
                        for id in &oids {
                            let mut header = Vec::new();
                            if read_blob_header(&mut blobs_in, &mut header).is_err()
                                || header.pop() != Some(b'\n')
                            {
                                return Err(unavailable("blob"));
                            }
                            let header =
                                std::str::from_utf8(&header).map_err(|_| unavailable("blob"))?;
                            let mut words = header.split(' ');
                            let (Some(answer), Some(kind), Some(size)) =
                                (words.next(), words.next(), words.next())
                            else {
                                return Err(unavailable("blob"));
                            };
                            if words.next().is_some() || answer != *id || kind != "blob" {
                                return Err(unavailable("blob"));
                            }
                            let size: u64 = size.parse().map_err(|_| unavailable("blob"))?;
                            if size > WORKTREE_FILE_MAX + 1 {
                                return Err(unavailable("blob"));
                            }
                            let mut content = Vec::new();
                            (&mut blobs_in)
                                .take(size)
                                .read_to_end(&mut content)
                                .map_err(|_| unavailable("blob"))?;
                            if content.len() as u64 != size {
                                return Err(unavailable("blob"));
                            }
                            let mut end = [0_u8; 1];
                            if std::io::Read::read_exact(&mut blobs_in, &mut end).is_err()
                                || end != *b"\n"
                            {
                                return Err(unavailable("blob"));
                            }
                            blobs.push(content);
                        }
                        Ok(())
                    },
                )
                .is_ok();
            if !ok || blobs.len() != oids.len() {
                return Ok(None);
            }
            for (index, blob) in blobs.into_iter().enumerate() {
                let read = &changed[index];
                let want = tracked.get(&read.rel).ok_or_else(|| unavailable("walk"))?;
                if blob != read.content || read.mode != want.mode {
                    updates.push(ReadFile {
                        rel: read.rel.clone(),
                        content: read.content.clone(),
                        mode: read.mode.clone(),
                    });
                }
            }
        }
        // Stage the changed bytes under our own names and hash them: one
        // `hash-object` per chunk, no TOCTOU (the bytes are already read).
        struct Staged {
            rel: Vec<u8>,
            oid: String,
            mode: String,
        }
        let mut staged: Vec<Staged> = Vec::new();
        for (chunk_no, group) in updates.chunks(HASH_CHUNK).enumerate() {
            let mut names: Vec<String> = Vec::new();
            for (at, read) in group.iter().enumerate() {
                let name = format!("{}-{at}", chunk_no * HASH_CHUNK + at);
                stage
                    .create_file(Path::new(&name), &read.content, 0o644)
                    .map_err(|_| unavailable("stage"))?;
                let path = self.dir.join("stage").join(&name);
                let text = path.to_str().ok_or_else(|| unavailable("stage"))?;
                if text.contains(['\n', '"', '\\']) {
                    return Ok(None);
                }
                names.push(text.to_string());
                staged.push(Staged {
                    rel: read.rel.clone(),
                    oid: String::new(),
                    mode: read.mode.clone(),
                });
            }
            let refs: Vec<&str> = names.iter().map(String::as_str).collect();
            // No `--no-filters` (old git has none): with no attributes
            // (our file is empty, the tree is ours) and `autocrlf=false`
            // no conversion runs on any git, so the hash is the bytes'.
            let mut args = vec!["hash-object", "-w", "--"];
            args.extend(refs);
            let output = self
                .run(git, &args, None)
                .map_err(|_| unavailable("hash"))?;
            if output.exit_code != 0 {
                return Ok(None);
            }
            let lines: Vec<&str> = std::str::from_utf8(&output.stdout)
                .map_err(|_| unavailable("hash"))?
                .lines()
                .collect();
            if lines.len() != names.len() {
                return Ok(None);
            }
            for (line, staged) in lines
                .into_iter()
                .zip(staged.iter_mut().skip(chunk_no * HASH_CHUNK))
            {
                let line = line.trim();
                if full_oid(line).is_none() {
                    return Ok(None);
                }
                staged.oid = line.to_string();
            }
        }
        // The index: the head tree plus our updates, then a commit.
        let wt = self.dir.join("wt");
        let index = self.dir.join("index.tmp");
        let _ = _scrub.repo.remove_link(Path::new("index.tmp"));
        let wt_text = wt.to_str().ok_or_else(|| unavailable("index"))?;
        let index_text = index.to_str().ok_or_else(|| unavailable("index"))?;
        let env = self.env_with(&[
            ("GIT_WORK_TREE", wt_text),
            ("GIT_INDEX_FILE", index_text),
            ("GIT_AUTHOR_NAME", "wefton review"),
            ("GIT_AUTHOR_EMAIL", "review@wefton.local"),
            ("GIT_COMMITTER_NAME", "wefton review"),
            ("GIT_COMMITTER_EMAIL", "review@wefton.local"),
        ]);
        let run = |args: &[&str], input: Option<&[u8]>| {
            self.run_env(git, args, input, &env)
                .map_err(|_| unavailable("index"))
                .and_then(|output| {
                    if output.exit_code == 0 {
                        Ok(output.stdout)
                    } else {
                        Err(unavailable("index"))
                    }
                })
        };
        run(&["read-tree", &head], None).map_err(|_| unavailable("index"))?;
        if !staged.is_empty() || !deleted.is_empty() {
            let mut info = Vec::new();
            for staged in &staged {
                info.extend_from_slice(staged.mode.as_bytes());
                info.push(b' ');
                info.extend_from_slice(staged.oid.as_bytes());
                info.push(b'\t');
                info.extend_from_slice(&staged.rel);
                info.push(0);
            }
            for rel in &deleted {
                info.extend_from_slice(b"0 ");
                info.extend_from_slice(b"0000000000000000000000000000000000000000");
                info.push(b'\t');
                info.extend_from_slice(rel);
                info.push(0);
            }
            run(&["update-index", "-z", "--index-info"], Some(&info))
                .map_err(|_| unavailable("index"))?;
        }
        let tree = run(&["write-tree"], None).map_err(|_| unavailable("index"))?;
        let tree = std::str::from_utf8(&tree)
            .ok()
            .map(str::trim)
            .filter(|tree| full_oid(tree).is_some())
            .ok_or_else(|| unavailable("index"))?;
        let commit = run(&["commit-tree", tree, "-p", &head], Some(b"worktree\n"))
            .map_err(|_| unavailable("index"))?;
        let commit = std::str::from_utf8(&commit)
            .ok()
            .map(str::trim)
            .filter(|commit| full_oid(commit).is_some())
            .ok_or_else(|| unavailable("index"))?;
        Ok(Some(WorktreeCommit {
            oid: commit.to_string(),
            submodules,
            files: staged.len() + deleted.len(),
        }))
    }

    /// Whether the worktree holds files the `head` commit does not track
    /// (our `.git` never counts; `ignore` skips the caller's own names).
    /// Unknown (caps exceeded, nothing readable) counts as present: the
    /// caller treats the worktree as changed.
    pub fn untracked_present(
        &self,
        git: &dyn GitRunPort,
        fs: &dyn FilesystemPort,
        head: &str,
        worktree: &Path,
        ignore: &dyn Fn(&[u8]) -> bool,
    ) -> bool {
        let Some(head) = full_oid(head) else {
            return true;
        };
        let Some(tracked) = tracked_paths(self, git, &head, false) else {
            return true;
        };
        // Through any link first: acquiring refuses a link itself.
        let Ok(worktree) = fs.real_path(worktree) else {
            return true;
        };
        let Ok(work) = crate::review_copy::base_manifest::open_directory(fs, &worktree) else {
            return true;
        };
        let mut entries: usize = 0;
        let mut stack = vec![PathBuf::new()];
        while let Some(dir) = stack.pop() {
            let Ok(listing) = work.list_entries(&dir) else {
                return true;
            };
            for entry in listing {
                entries += 1;
                if entries > WORKTREE_MAX_ENTRIES {
                    return true;
                }
                if !is_plain_name(&entry.name) {
                    return true;
                }
                let child = dir.join(&entry.name);
                let Some(rel) = rel_bytes(&child) else {
                    continue;
                };
                if rel == b".git" || rel.starts_with(b".git/") {
                    continue;
                }
                if entry.kind == ListedKind::Directory {
                    stack.push(child);
                    continue;
                }
                if !tracked.contains_key(&rel) && !ignore(&rel) {
                    return true;
                }
            }
        }
        false
    }
}

#[cfg(test)]
mod review_repo_tests {
    use super::*;

    fn oid(byte: u8) -> String {
        std::iter::repeat_n(char::from_digit(u32::from(byte % 16), 16).unwrap(), 40).collect()
    }

    #[test]
    fn a_missing_batch_delimiter_cannot_consume_the_blob() {
        let mut header = Vec::new();
        let bytes = [b'x'; 4096];
        let mut input = bytes.as_slice();
        read_blob_header(&mut input, &mut header).unwrap();
        assert_eq!(header.len(), 91);
        assert_eq!(input.len(), bytes.len() - 91);
    }

    #[test]
    fn only_full_ids_name_commits() {
        assert!(full_oid(&oid(1)).is_some());
        assert!(full_oid(&"A".repeat(40)).is_some());
        assert!(full_oid(&"b".repeat(64)).is_some());
        for bad in [
            "",
            "HEAD",
            "main",
            "abc1234",
            &"g".repeat(40),
            "main^{commit}",
        ] {
            assert!(full_oid(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn the_changed_list_parses_modes_ids_status_and_bytes() {
        let old = oid(1);
        let new = oid(2);
        let raw = format!(":100644 100755 {old} {new} M\0a/b \u{1}c.txt\0");
        let entries = parse_changed(raw.as_bytes()).expect("entries");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].old_mode, "100644");
        assert_eq!(entries[0].new_mode, "100755");
        assert_eq!(entries[0].old_id, old);
        assert_eq!(entries[0].status, b'M');
        assert_eq!(entries[0].path, b"a/b \x01c.txt");
        assert!(!entries[0].is_submodule());
        assert_eq!(entries[0].content_id(), Some(new.as_str()));
    }

    #[test]
    fn a_submodule_is_an_entry_with_both_ids() {
        let old = oid(3);
        let new = oid(4);
        let raw = format!(":160000 160000 {old} {new} M\0submod\0");
        let entries = parse_changed(raw.as_bytes()).expect("entries");
        assert!(entries[0].is_submodule());
        assert_eq!(entries[0].content_id(), None);
    }

    #[test]
    fn a_corrupt_changed_list_fails_closed() {
        // A rename pair (only one field per entry is read): the dangling
        // second name corrupts the next header and fails.
        let raw = b":100644 100644 aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb R100\0new\0old\0";
        assert!(parse_changed(raw).is_err());
        for raw in [
            b":100644 100644 zzz M\0p\0".as_slice(),
            b":100644 100644 aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb M\0\0"
                .as_slice(),
            b":100644 100755 aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb X\0p\0"
                .as_slice(),
            b"100644 100755 aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb M\0p\0trailing"
                .as_slice(),
        ] {
            assert!(parse_changed(raw).is_err(), "{raw:?}");
        }
        assert!(parse_changed(b"").expect("empty").is_empty());
    }

    #[test]
    fn the_environment_pins_everything_git_would_read() {
        // Nowhere real: the environment only names folders, never opens one.
        let dir = PathBuf::from("review-repo-env-test");
        let repo = ReviewRepo {
            dir: dir.clone(),
            alternates: vec![dir.join("objects")],
            _filling: None,
        };
        let env = repo.env();
        for (key, value) in [
            ("HOME", "/nonexistent"),
            ("GIT_CONFIG_NOSYSTEM", "1"),
            ("GIT_CONFIG_GLOBAL", "/dev/null"),
            ("GIT_CONFIG_SYSTEM", "/dev/null"),
            ("GIT_ATTR_NOSYSTEM", "1"),
            ("GIT_TERMINAL_PROMPT", "0"),
            ("LC_ALL", "C"),
        ] {
            assert_eq!(env.get(key).map(String::as_str), Some(value), "{key}");
        }
        assert!(
            env.get("GIT_ALTERNATE_OBJECT_DIRECTORIES")
                .is_some_and(|dirs| dirs.contains("objects")),
            "{env:?}"
        );
        assert!(!env.contains_key("GIT_DIR"), "{env:?}");
    }

    #[test]
    fn every_diff_disables_outside_programs_and_hiding() {
        let dir = PathBuf::from("/tmp");
        let repo = ReviewRepo {
            dir,
            alternates: Vec::new(),
            _filling: None,
        };
        let argv = repo.argv(&["diff", "--name-only", "a", "b", "--"]);
        for flag in [
            "--no-replace-objects",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=none",
            "--no-color",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--submodule=short",
        ] {
            assert!(argv.contains(&flag.to_string()), "{argv:?}");
        }
        assert!(
            repo.argv(&["-c", "a=b", "diff", "x"])
                .contains(&"--no-ext-diff".to_string())
        );
        let plain = repo.argv(&["ls-tree", "-r", "HEAD"]);
        assert!(!plain.contains(&"--no-ext-diff".to_string()), "{plain:?}");
        assert!(
            plain.contains(&"--no-replace-objects".to_string()),
            "{plain:?}"
        );
    }
}

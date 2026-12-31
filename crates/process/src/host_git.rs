//! The one place that decides how a git command wefton runs on the host is started.
//!
//! Repository settings can name programs that git starts, and any repository
//! the program works on may have been written by an agent. So a git command
//! that works on a repository runs inside a sandbox that has no network,
//! none of the host's secrets or settings, and nothing writable except that
//! workspace and the paths the command names, in every repository, from the
//! first command on. Wefton's own git commands never run the hooks, filters
//! and helper programs of a repository outside the sandbox: on Linux a
//! repository command is refused, naming bubblewrap and the repair, when no
//! sandbox can start. Only a command that works on no repository at all runs
//! directly: a global or system setting read, a repository-free command such
//! as `init` or `clone` into a fresh folder, or a folder only wefton has
//! written and is still filling. Test builds keep a direct way for
//! repositories below the test's own temporary folder only.
//! 儲存庫設定可以指定 git 要啟動的程式，而程式經手的每個儲存庫都可能被代理寫過。
//! 因此，凡是操作儲存庫的 git 指令一律在沙盒中執行：沒有網路、拿不到主機的密鑰與
//! 設定、只能寫入該工作區。wefton 自己的 git 指令絕不會在沙盒外執行儲存庫的
//! hooks、filters 與 helper 程式：在 Linux 上沙盒無法啟動時，操作儲存庫的指令會被
//! 拒絕並指出 bubblewrap 與修復方式。只有完全不碰儲存庫的指令才直接執行：讀取全域或
//! 系統設定、在空目錄裡的 init、clone，或只有 wefton 寫過且仍在填寫中的目錄。測試版
//! 本只為測試暫存目錄下的儲存庫保留直接執行的路徑。

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io;
#[cfg(target_os = "linux")]
use std::path::Component;
use std::path::{Path, PathBuf};
#[cfg(target_os = "linux")]
use wefton_foundation::data_folder::{data_folder_above, in_data_folder};

/// `-c` words that neuter every repository setting that can name a
/// program, for git running directly on the host. The one shared list
/// serves every direct path (`host_git` itself, `neutral()` and the
/// review argv), so no caller can forget one. Pure word-building, no
/// platform dependency: the caller passes the hooks value for its
/// platform (`/dev/null` on unix, an empty folder the caller holds
/// elsewhere).
pub(crate) fn neuter_words(hooks_config: OsString, args: &[OsString]) -> Vec<OsString> {
    use wefton_execution_ports::process::{
        DIRECT_GIT_NEUTER_SETTINGS, direct_git_shows_diff, git_subcommand_at,
    };
    let mut words: Vec<OsString> = vec!["-c".into(), hooks_config];
    for config in DIRECT_GIT_NEUTER_SETTINGS {
        words.extend(["-c".into(), OsString::from(config)]);
    }
    // The subcommand past leading `-C`/`-c` options: a leading option
    // never hides it from the flags below.
    let spelled: Vec<_> = args.iter().map(|arg| arg.to_string_lossy()).collect();
    let refs: Vec<&str> = spelled.iter().map(|word| word.as_ref()).collect();
    let at = git_subcommand_at(&refs);
    let shows_diff = refs
        .get(at)
        .is_some_and(|subcommand| direct_git_shows_diff(subcommand));
    let mut options = true;
    for (index, arg) in args.iter().enumerate() {
        let word = arg.to_str();
        if index == at {
            // Before the subcommand: no pager program of the
            // repository ever runs (`core.pager=cat` alone does not
            // stop `pager.<cmd>` on a terminal).
            words.push("--no-pager".into());
        }
        if shows_diff && options && word == Some("--ext-diff") {
            words.push("--no-ext-diff".into());
        } else if shows_diff && options && word == Some("--textconv") {
            words.push("--no-textconv".into());
        } else {
            words.push(arg.clone());
        }
        if shows_diff && index == at {
            words.push("--no-ext-diff".into());
            words.push("--no-textconv".into());
        }
        if word == Some("--") {
            options = false;
        }
    }
    words
}

/// Limits of one confined git process: address space, size of any file it writes,
/// processor seconds, no core files. The caller adds a wall-clock limit and an output cap.
#[cfg(target_os = "linux")]
const LIMITS: [&str; 4] = [
    "--as=4294967296",
    "--fsize=4294967296",
    "--cpu=120",
    "--core=0",
];
/// Large files are treated as binary and packs are mapped in small windows, so that a
/// small repository cannot make git expand it all in memory.
#[cfg(target_os = "linux")]
const SIZE_SETTINGS: [&str; 4] = [
    "core.bigFileThreshold=64m",
    "core.packedGitWindowSize=32m",
    "core.packedGitLimit=512m",
    "repack.updateServerInfo=false",
];
/// Hands the filter to bubblewrap on descriptor 9 through a file that is gone before it starts.
#[cfg(target_os = "linux")]
const WITH_FILTER: &str = concat!(
    "f=$(mktemp) && printf \"$1\" >\"$f\" && exec 9<\"$f\" && rm -f \"$f\" ",
    "&& shift && exec \"$@\"; exit 126"
);
pub use wefton_foundation::data_folder::DATA_STORE_FILE;

/// A prepared git command: the program to start, its arguments and its whole environment.
#[derive(Debug)]
pub struct HostGit {
    pub program: OsString,
    pub args: Vec<OsString>,
    pub env: BTreeMap<String, String>,
    pub confined: bool,
    /// The sandbox's filter, open until the command has started.
    #[cfg(target_os = "linux")]
    pub(crate) filter: Option<std::sync::Arc<crate::sealed_filter::SealedFilter>>,
    /// Filter drivers neutralized via `GIT_CONFIG_COUNT` for this call.
    pub(crate) neutralized_filters: Vec<crate::git_drivers::NeutralizedFilter>,
    /// Merge drivers neutralized via `GIT_CONFIG_COUNT` for this call.
    pub(crate) neutralized_merge_drivers: Vec<String>,
    /// Clean user-facing command words for refusal messages.
    pub(crate) display_args: Vec<String>,
}

impl HostGit {
    /// Run this prepared git command in `cwd` and capture its output.
    /// If git stopped because of a neutralized filter driver, return the
    /// bilingual refusal naming the driver, path, and exact git command.
    /// If git stopped with a conflict and a merge driver was neutralized,
    /// append the one-line explanation to stderr.
    pub fn run_output(self, cwd: &Path) -> io::Result<std::process::Output> {
        let neutralized_filters = self.neutralized_filters.clone();
        let neutralized_merge_drivers = self.neutralized_merge_drivers.clone();
        let display_args = self.display_args.clone();
        let mut output = self
            .command(cwd)
            .stdin(std::process::Stdio::null())
            .output()?;
        if !output.status.success() {
            if let Some(refusal) = crate::git_drivers::detect_neutralized_filter_stop(
                &output.stderr,
                &neutralized_filters,
                &display_args,
            ) {
                return Err(io::Error::new(io::ErrorKind::PermissionDenied, refusal));
            }
            crate::git_drivers::maybe_append_merge_driver_note(
                &mut output.stderr,
                &output.stdout,
                output.status.code().unwrap_or(-1),
                &neutralized_merge_drivers,
                &display_args,
            );
        }
        Ok(output)
    }

    /// A command that starts in `cwd` with exactly the prepared environment.
    pub fn command(self, cwd: &Path) -> std::process::Command {
        let mut command = self.unplaced_command();
        command.current_dir(cwd);
        command
    }

    /// The same without a start folder, for a caller that sets it when it starts.
    pub fn unplaced_command(self) -> std::process::Command {
        let mut command = std::process::Command::new(self.program);
        command.args(self.args).env_clear().envs(self.env);
        #[cfg(target_os = "linux")]
        if let Some(filter) = self.filter {
            filter.give(&mut command);
        }
        command
    }
}

// Where the line is drawn: by whether git works on a repository. A command that works
// on a repository is confined, wherever the repository lies, with one exception that has
// to be said and proven: a folder that wefton found empty and is still filling by itself
// holds nothing but what wefton put there. A command with no repository runs directly.
// 依「是否操作儲存庫」劃線：凡是操作儲存庫的指令，不論儲存庫在哪裡，一律進沙盒；唯一
// 例外是 wefton 發現為空、且仍由自己填寫中的目錄。完全不碰儲存庫的指令才直接執行。
#[cfg(target_os = "linux")]
static FILLING: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

/// Where the git command starts among its arguments: past `-C`, `-c` and other options.
#[cfg(target_os = "linux")]
fn command_at(args: &[OsString]) -> usize {
    let mut at = 0;
    while let Some(word) = args.get(at) {
        if word == "-C" || word == "-c" {
            at += 2;
        } else if word.to_string_lossy().starts_with('-') {
            at += 1;
        } else {
            break;
        }
    }
    at.min(args.len())
}

/// The short list of commands proven to start no program a repository names: removing a
/// worktree by force, which only deletes. Everything else is confined.
#[cfg(target_os = "linux")]
fn runs_nothing(args: &[OsString]) -> bool {
    let rest = &args[command_at(args)..];
    rest.len() > 2 && rest[0] == "worktree" && rest[1] == "remove" && rest[2] == "--force"
}

/// Whether the call reads another repository as a remote: `fetch`, `clone`,
/// `pull` and `ls-remote` name a source repository besides the one they run
/// in. Decided by the subcommand alone, past leading options, never by
/// where any word points. The caller confines such a call whenever a
/// sandbox starts, so a fill `fetch` takes the sandbox whatever its
/// source path is spelled like.
#[cfg(target_os = "linux")]
fn reads_another_repository(args: &[OsString]) -> bool {
    use wefton_execution_ports::process::git_subcommand_at;
    let spelled: Vec<_> = args.iter().map(|arg| arg.to_string_lossy()).collect();
    let refs: Vec<&str> = spelled.iter().map(|word| word.as_ref()).collect();
    let at = git_subcommand_at(&refs);
    refs.get(at).is_some_and(|subcommand| {
        matches!(subcommand, &"fetch" | &"clone" | &"pull" | &"ls-remote")
    })
}

/// Flags of the creating commands that take a value: the value is
/// never the created folder, even when it is an absolute path that is
/// not there (`--template /elsewhere`, `-c include.path=/file`).
#[cfg(target_os = "linux")]
const CREATION_VALUE_FLAGS: &[&str] = &[
    "-C",
    "-c",
    "--config",
    "--git-dir",
    "--work-tree",
    "--template",
    "--separate-git-dir",
    "--reference",
    "--reference-if-able",
    "--bundle-uri",
    "-b",
    "-B",
    "--branch",
    "-o",
    "--origin",
    "--depth",
    "--shared",
    "--object-format",
    "-j",
    "--jobs",
    "--filter",
    "--upload-pack",
];

/// The folder a creating command names outside the workspace, if it
/// names one: `clone <src> <dir>`, `worktree add <dir>`, `init <dir>`.
/// Binding the workspace manufactures its parent chain inside the
/// sandbox, so without a bind the creation would land in the
/// sandbox's scratch and vanish on exit: success with no effect. The
/// answer is made on the host and bound in, so the creation lands
/// where it was asked. `None` when the target is inside the workspace
/// (already bound writable), already there (the argument binds cover
/// it), or not named (a lone source, a detached revision, a flag value).
#[cfg(target_os = "linux")]
fn creation_target(args: &[OsString], cwd: &Path, root: &Path) -> Option<PathBuf> {
    let rest = args.get(command_at(args)..)?;
    let command = rest.first()?.to_string_lossy();
    let (words, wants_last) = match command.as_ref() {
        "clone" => (rest.get(1..)?, true),
        "worktree" if rest.get(1).is_some_and(|word| word == "add") => (rest.get(2..)?, false),
        "init" => (rest.get(1..)?, false),
        _ => return None,
    };
    let mut positionals: Vec<&OsString> = Vec::new();
    let mut detached = false;
    let mut skip_value = false;
    let mut only_positional = false;
    for word in words {
        if skip_value {
            skip_value = false;
            continue;
        }
        if only_positional {
            positionals.push(word);
            continue;
        }
        let text = word.to_string_lossy();
        if text == "--" {
            only_positional = true;
        } else if text == "--detach" {
            detached = true;
        } else if text.starts_with('-') && text.len() > 1 {
            if CREATION_VALUE_FLAGS.contains(&text.as_ref()) {
                skip_value = true;
            } else if !text.starts_with("--")
                && let Some(bundle) = text.strip_prefix('-')
            {
                // A short bundle (`-qb branch`): only a value-taking
                // flag takes the next word, and only when last, since
                // anything after it is its attached value (`-qbmain`).
                for (at, flag) in bundle.char_indices() {
                    if ['b', 'B', 'o', 'j', 'c', 'C'].contains(&flag) {
                        skip_value = bundle[at + flag.len_utf8()..].is_empty();
                        break;
                    }
                }
            }
        } else {
            positionals.push(word);
        }
    }
    if wants_last && positionals.len() < 2 {
        // `clone <src>`: the folder defaults into the start folder.
        return None;
    }
    if detached && positionals.len() < 2 {
        // `worktree add --detach <rev>`: the only word is a revision.
        return None;
    }
    let spelled = if wants_last {
        positionals.last()?
    } else {
        positionals.first()?
    };
    let path = PathBuf::from(spelled);
    let absolute = lexical(&if path.is_absolute() {
        path
    } else {
        cwd.join(path)
    });
    if absolute.starts_with(root) || absolute.exists() {
        return None;
    }
    Some(absolute)
}

/// Executable name used for both PATH diagnostics and host Git resolution.
pub const GIT_PROGRAM: &str = "git";

/// The `git` the caller would start: resolved on the host through the
/// caller's own search path, absolute folders only (a relative folder
/// is read from the start folder, which may hold an agent's writing).
/// The sandbox starts it by absolute path, with the file itself bound
/// read-only; its folder is never bound. `None` when no `git` resolves:
/// the sandbox then says `git` and the scrubbed path answers, as before.
#[cfg(target_os = "linux")]
fn caller_git(env: &BTreeMap<String, String>) -> Option<PathBuf> {
    let path = env.get("PATH")?;
    for dir in std::env::split_paths(path) {
        if !dir.is_absolute() {
            continue;
        }
        let candidate = dir.join(GIT_PROGRAM);
        // A file, or a link to one; a folder never runs, and what is
        // not executable fails loudly at the start, as under a shell.
        if candidate.is_file() {
            return Some(lexical(&candidate));
        }
    }
    None
}

/// The system git a caller git that does not start inside falls back to.
#[cfg(target_os = "linux")]
const SYSTEM_GIT: &str = "/usr/bin/git";

/// How long the inside-start probe may take: `git --version` answers in
/// milliseconds; a hung wrapper falls back instead of hanging the caller.
#[cfg(target_os = "linux")]
const PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

/// Whether a caller git under `dir` needs no bind: under the workspace
/// or under the system folders the sandbox covers already.
#[cfg(target_os = "linux")]
fn caller_git_covered(dir: &Path, root: &Path) -> bool {
    dir.starts_with(root)
        || ["/usr", "/bin", "/lib", "/lib64", "/etc/alternatives"]
            .iter()
            .any(|prefix| dir.starts_with(prefix))
}

/// The read-only binds a caller git outside the covered folders needs:
/// the file itself by its spelled and its real path, plus the
/// `<prefix>/libexec/git-core`, `<prefix>/lib` and `<prefix>/share/git-core`
/// folders that exist when the real path is `<prefix>/bin/git` (a
/// Homebrew, conda or nix git). Never the folder that holds the file,
/// and never a prefix at or above the person's home: a git beside the
/// person's own files gets its file only.
#[cfg(target_os = "linux")]
fn caller_git_ro_binds(spelled: &Path, env: &BTreeMap<String, String>) -> Vec<PathBuf> {
    let mut binds = vec![spelled.to_path_buf()];
    let real = std::fs::canonicalize(spelled).unwrap_or_else(|_| spelled.to_path_buf());
    if real != *spelled {
        binds.push(real.clone());
    }
    let prefix = if real.file_name().is_some_and(|name| name == "git")
        && let Some(bin) = real.parent()
        && bin.file_name().is_some_and(|name| name == "bin")
    {
        bin.parent()
    } else {
        None
    };
    let Some(prefix) = prefix else {
        return binds;
    };
    let home = env
        .get("HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
        .map(|home| std::fs::canonicalize(&home).unwrap_or(home));
    // At or above the home the prefix stays out; below it its library
    // folders are bound read-only. Without a usable home there is no
    // prefix bind at all: the probe below then decides.
    if !home
        .as_deref()
        .is_some_and(|home| !home.starts_with(prefix))
    {
        return binds;
    }
    for dir in ["libexec/git-core", "lib", "share/git-core"] {
        let path = prefix.join(dir);
        if path.symlink_metadata().is_ok() {
            binds.push(path);
        }
    }
    binds
}

/// What the inside-start probe is remembered by: the real path plus the
/// size and time of the file, so a replaced git is looked at again.
#[cfg(target_os = "linux")]
#[derive(Hash, PartialEq, Eq)]
struct ProbeKey {
    real: PathBuf,
    size: u64,
    modified: std::time::SystemTime,
}

#[cfg(target_os = "linux")]
static PROBE_ONCE: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<ProbeKey, bool>>,
> = std::sync::OnceLock::new();

#[cfg(target_os = "linux")]
fn probe_seen() -> &'static std::sync::Mutex<std::collections::HashMap<ProbeKey, bool>> {
    PROBE_ONCE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// The system-call filter bytes as octal escapes for the shell
/// wrapper, shared by the confined command and the probe below.
#[cfg(target_os = "linux")]
fn filter_octal() -> String {
    wefton_foundation::seccomp_filter::program()
        .iter()
        .map(|byte| format!("\\{byte:03o}"))
        .collect()
}

/// Whether that git starts inside a sandbox shaped like the git one:
/// the same mounts, the same pinned environment, the same system-call
/// filter, the same mark and the same resource limits, but no
/// workspace and no caller settings. Looked at once per process per
/// path, size and time; both answers are kept.
#[cfg(target_os = "linux")]
fn caller_git_starts_inside(spelled: &Path, binds: &[PathBuf]) -> bool {
    let real = std::fs::canonicalize(spelled).unwrap_or_else(|_| spelled.to_path_buf());
    if let Ok(meta) = std::fs::metadata(&real) {
        let key = ProbeKey {
            real,
            size: meta.len(),
            modified: meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH),
        };
        if let Ok(guard) = probe_seen().lock()
            && let Some(seen) = guard.get(&key)
        {
            return *seen;
        }
        let starts = probe_git_inside(bwrap_program(), spelled, binds);
        if let Ok(mut guard) = probe_seen().lock() {
            guard.insert(key, starts);
        }
        return starts;
    }
    probe_git_inside(bwrap_program(), spelled, binds)
}

/// Run `<spelled> --version` inside a sandbox shaped like the git one.
/// Any failure to start, any nonzero exit and any timeout answer
/// `false`. Launched like the confined command itself (shell wrapper,
/// filter on descriptor 9, mark, resource limits), so the wall's
/// kernel signs hold for it too. The caller-git check passes its git
/// (and falls back to the system git on `false`); the usable check
/// passes `/usr/bin/true`, which the shape binds from the system
/// folders, so the probe and the launch cannot disagree about what
/// "can sandbox" means.
/// Only options that bubblewrap 0.6.1 (Ubuntu 22.04) knows: `--size` is
/// newer, and one unknown option refuses every git call. `LIMITS` holds
/// what git may use.
#[cfg(target_os = "linux")]
fn probe_git_inside(bwrap: &str, spelled: &Path, binds: &[PathBuf]) -> bool {
    let filter = filter_octal();
    if filter.is_empty() {
        return false;
    }
    let mut args: Vec<OsString> = [
        "--new-session",
        "--unshare-all",
        "--cap-drop",
        "ALL",
        "--ro-bind",
        "/usr",
        "/usr",
    ]
    .map(OsString::from)
    .into();
    for dir in [
        "/bin",
        "/lib",
        "/lib64",
        "/etc/alternatives",
        "/etc/ld.so.cache",
    ] {
        args.extend([OsString::from("--ro-bind-try"), dir.into(), dir.into()]);
    }
    args.extend(["--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp"].map(OsString::from));
    for bind in binds {
        args.extend([
            OsString::from("--ro-bind"),
            bind.as_os_str().to_owned(),
            bind.as_os_str().to_owned(),
        ]);
    }
    args.extend([OsString::from("--chdir"), OsString::from("/tmp")]);
    args.push(OsString::from("--clearenv"));
    for (key, value) in [("PATH", "/usr/local/bin:/usr/bin:/bin"), ("HOME", "/tmp")] {
        args.extend([
            OsString::from("--setenv"),
            OsString::from(key),
            OsString::from(value),
        ]);
    }
    for word in wefton_contracts::sandbox_role::sandbox_mark_argv() {
        args.push(word.into());
    }
    args.extend(["--seccomp", "9", "--", "/usr/bin/prlimit"].map(OsString::from));
    args.extend(LIMITS.map(OsString::from));
    args.extend([
        OsString::from("--"),
        spelled.as_os_str().to_owned(),
        OsString::from("--version"),
    ]);
    let mut shell: Vec<OsString> = vec![
        "-c".into(),
        WITH_FILTER.into(),
        "wefton-git".into(),
        filter.into(),
        bwrap.into(),
    ];
    shell.extend(args);
    let mut command = std::process::Command::new("/bin/sh");
    let mut child = match command
        .args(&shell)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(_) => return false,
    };
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) => {
                if start.elapsed() > PROBE_TIMEOUT {
                    // Our own probe child only, through its own handle.
                    let _ = child.kill();
                    let _ = child.wait();
                    return false;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(_) => return false,
        }
    }
}

/// The git word and its extra read-only binds: covered (workspace or
/// system) needs no bind and no probe, as before; elsewhere the file
/// and its prefix libraries are bound read-only, and a git that does
/// not start inside falls back to the system one. With no system git
/// either the command is refused, naming the file and what to do.
/// `system_git` is [`SYSTEM_GIT`] in production, injected in tests.
#[cfg(target_os = "linux")]
fn resolve_caller_git(
    env: &BTreeMap<String, String>,
    root: &Path,
    system_git: &Path,
) -> io::Result<(Option<PathBuf>, Vec<PathBuf>)> {
    let resolved = caller_git(env);
    let Some(spelled) = resolved else {
        return Ok((None, Vec::new()));
    };
    if spelled
        .parent()
        .is_none_or(|dir| caller_git_covered(dir, root))
    {
        return Ok((Some(spelled), Vec::new()));
    }
    let binds = caller_git_ro_binds(&spelled, env);
    if caller_git_starts_inside(&spelled, &binds) {
        return Ok((Some(spelled), binds));
    }
    if system_git.is_file() {
        return Ok((Some(system_git.to_path_buf()), Vec::new()));
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        format!(
            "cannot run {}: it does not start in the git sandbox and {} is missing; install the system git",
            spelled.display(),
            system_git.display()
        ),
    ))
}

/// A setting read that touches no repository: `git config --global ...` or
/// `git config --system ...` without a repository scope. It reads the
/// person's or the machine's settings only, so there is nothing to confine;
/// in particular the person's identity stays readable without confining `/`.
/// Anything with a repository scope (`--local`, `--worktree`, `--file`)
/// stays confined.
#[cfg(target_os = "linux")]
fn reads_no_repository(args: &[OsString]) -> bool {
    let rest = &args[command_at(args)..];
    if rest.first().is_none_or(|command| command != "config") {
        return false;
    }
    let has = |flag: &str| rest.iter().any(|arg| arg == flag);
    let has_repo_scope = has("--local")
        || has("--worktree")
        || has("--file")
        || rest.iter().any(|arg| {
            let text = arg.to_string_lossy();
            text.starts_with("--file=") || text == "-f"
        });
    (has("--global") || has("--system")) && !has_repo_scope
}

/// The common git folder of the project's repository: the one folder beside the workspace
/// that git in a seat's worktree may see. Made only from the [`GitRepo`] value the caller
/// passes (the record's verified folder, or the person's own path while opening), taken
/// as stored on the host side; never from anything inside a workspace. The fields stay
/// private so a caller cannot forge or redirect one: the only roads are the verified
/// folder in the value and [`known_git_folder`] for the person's own path.
///
/// [`GitRepo`]: wefton_foundation::git_repo::GitRepo
#[cfg(target_os = "linux")]
#[derive(Debug, Clone)]
pub struct KnownGitFolder {
    /// The common folder itself, by real path: what the sandbox binds.
    common: PathBuf,
    /// What `commondir` must name back: same device and inode, or git is refused.
    dev: u64,
    ino: u64,
}

/// The known folder for this call from the value that says whose repository it runs for:
/// the project record's verified git folder for a project or a seat, taken as stored
/// (the worktree's own `.git` is never followed to find it); the person's own path for
/// an open (climbed to the repository it names first, since the person may stand in a
/// folder below it), none for a folder wefton itself just made. Anything unusable quietly
/// means no known folder: a self-contained checkout never needs one, and a seat without
/// one is refused where it is bound, with the one sentence naming the missing folder.
#[cfg(target_os = "linux")]
fn known_from_repo(repo: &wefton_foundation::git_repo::GitRepo) -> Option<KnownGitFolder> {
    use wefton_foundation::git_repo::GitRepoCase;
    match repo.case() {
        GitRepoCase::Fresh => None,
        GitRepoCase::Project | GitRepoCase::Seat => {
            let verified = repo.verified()?;
            Some(KnownGitFolder {
                common: verified.path().to_path_buf(),
                dev: verified.dev(),
                ino: verified.ino(),
            })
        }
        GitRepoCase::PersonPath => {
            let root = person_repo_root(repo.known_source()?)?;
            known_git_folder(&root).ok()
        }
    }
}

/// The repository the person's path names: the nearest folder at or above it that holds
/// a `.git`, by real path. `None` when the path names no repository at all.
#[cfg(target_os = "linux")]
pub fn person_repo_root(path: &Path) -> Option<PathBuf> {
    let mut current = std::fs::canonicalize(path).ok()?;
    loop {
        if current.join(".git").symlink_metadata().is_ok() {
            return Some(current);
        }
        if !current.pop() {
            return None;
        }
    }
}

/// The first line of a repository pointer file, read without waiting and without
/// following links: for the project-open sentence that names which folder to open
/// instead when a linked worktree's pointer does not verify. `None` when the file
/// cannot be read that way.
#[cfg(target_os = "linux")]
pub fn repo_pointer_line(path: &Path) -> Option<String> {
    read_repo_first_line(path).ok()
}

/// The common git folder of the repository the person's path names, resolved here on the
/// host side while opening, before any record exists: the person's own act, never a
/// project call's. A main checkout lends its `.git` folder, a bare repository lends
/// itself, and a linked worktree lends the common folder its pointer resolves to, after
/// the back link and the repository shape verify it; a submodule, a missing or plain
/// folder is refused with one sentence. Only pointer lines are read, with the capped
/// no-follow reader; the seat's own files are never consulted. Record calls take the
/// stored folder from their value instead and never reach this function.
#[cfg(target_os = "linux")]
pub fn known_git_folder(project: &Path) -> io::Result<KnownGitFolder> {
    use std::os::unix::fs::MetadataExt;
    let root = std::fs::canonicalize(project).map_err(|_| not_a_project_repo(project))?;
    let dotgit = root.join(".git");
    let common = if dotgit.symlink_metadata().is_ok_and(|meta| meta.is_dir()) {
        std::fs::canonicalize(&dotgit).map_err(|_| not_a_project_repo(project))?
    } else if dotgit.symlink_metadata().is_ok_and(|meta| meta.is_file()) {
        linked_common(&root, &dotgit).map_err(|_| not_a_project_repo(project))?
    } else if is_repo_shape(&root) {
        root
    } else {
        return Err(not_a_project_repo(project));
    };
    let meta = std::fs::metadata(&common).map_err(|_| not_a_project_repo(project))?;
    Ok(KnownGitFolder {
        common,
        dev: meta.dev(),
        ino: meta.ino(),
    })
}

/// A folder shaped like a git repository: a `HEAD` file with `objects/` and `refs/` below it.
/// Shape only; no content is read.
#[cfg(target_os = "linux")]
fn is_repo_shape(root: &Path) -> bool {
    root.join("HEAD")
        .symlink_metadata()
        .is_ok_and(|meta| meta.is_file())
        && root
            .join("objects")
            .symlink_metadata()
            .is_ok_and(|meta| meta.is_dir())
        && root
            .join("refs")
            .symlink_metadata()
            .is_ok_and(|meta| meta.is_dir())
}

/// A linked worktree's admin folder and common folder: its `.git` pointer
/// names an admin folder, whose back link must name this work tree back and whose
/// `commondir` must resolve to a folder of repository shape with the admin below its
/// `worktrees/`. Both directions are proved. `None` for anything but that shape.
#[cfg(target_os = "linux")]
fn linked_worktree_dirs(root: &Path, dotgit: &Path) -> Option<(PathBuf, PathBuf)> {
    let pointer = read_repo_first_line(dotgit).ok()?;
    let spelled = pointer
        .strip_prefix("gitdir:")
        .map(str::trim)
        .filter(|text| !text.is_empty())?;
    let admin = std::fs::canonicalize(root.join(spelled)).ok()?;
    let back = read_repo_first_line(&admin.join("gitdir")).ok()?;
    let back_target = std::fs::canonicalize(admin.join(back.trim())).ok()?;
    if back_target != *dotgit {
        return None;
    }
    let common_text = read_repo_first_line(&admin.join("commondir")).ok()?;
    let common = std::fs::canonicalize(admin.join(common_text.trim())).ok()?;
    let worktrees = common.join("worktrees");
    if admin == worktrees || !admin.starts_with(&worktrees) {
        return None;
    }
    if !is_repo_shape(&common) {
        return None;
    }
    Some((admin, common))
}

/// The common folder of a linked worktree the person is opening: both directions are
/// proved, but only shape: the folder is the person's own truth at open, stored in the
/// row then and never re-derived after. Anything but that shape refuses.
#[cfg(target_os = "linux")]
fn linked_common(root: &Path, dotgit: &Path) -> io::Result<PathBuf> {
    let fail = || io::Error::new(io::ErrorKind::InvalidInput, "not a linked worktree");
    linked_worktree_dirs(root, dotgit)
        .map(|(_, common)| common)
        .ok_or_else(fail)
}

/// The git folders a fetch source at `path` needs besides itself, so confined
/// git reads what host git would: a linked worktree's admin folder and common
/// folder (both directions proved), a submodule's named git folder when it is
/// repository-shaped, a linked `.git`'s target when it is repository-shaped.
/// A plain `.git` folder, a bare repository, a bundle or garbage needs
/// nothing. Callers bind what comes back read-only, under the same checks
/// as any bound path; a concurrent swap fails closed (the new pointer names
/// folders that are not bound).
#[cfg(target_os = "linux")]
fn source_git_dirs(path: &Path) -> Vec<PathBuf> {
    let Ok(real) = std::fs::canonicalize(path) else {
        return Vec::new();
    };
    let dotgit = real.join(".git");
    if let Some((admin, common)) = linked_worktree_dirs(&real, &dotgit) {
        return vec![admin, common];
    }
    let target = match dotgit.symlink_metadata() {
        Ok(meta) if meta.is_symlink() => std::fs::read_link(&dotgit)
            .ok()
            .map(|named| dotgit.parent().unwrap_or(&real).join(named)),
        Ok(meta) if meta.is_file() => read_repo_first_line(&dotgit)
            .ok()
            .and_then(|line| {
                line.strip_prefix("gitdir:")
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                    .map(str::to_owned)
            })
            .map(|named| real.join(named)),
        _ => None,
    };
    let Some(target) = target else {
        return Vec::new();
    };
    let Ok(target) = std::fs::canonicalize(&target) else {
        return Vec::new();
    };
    if is_repo_shape(&target) {
        vec![target]
    } else {
        Vec::new()
    }
}

/// One sentence: `project` cannot serve as the known git folder.
#[cfg(target_os = "linux")]
fn not_a_project_repo(project: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        format!(
            "cannot run git for {}: it is not the project's own repository (a main checkout, a bare one or a linked worktree); open the repository that holds it / 無法為 {} 執行 git：它不是專案自己的儲存庫（主工作樹、裸儲存庫或連結的工作樹）；請開啟持有它的儲存庫",
            project.display(),
            project.display()
        ),
    )
}

/// How much of a repository file is read: a pointer line lives at the start; without a cap a
/// bloated file would cost every git command a long read.
#[cfg(target_os = "linux")]
const REPO_FILE_CAP: u64 = 64 * 1024;

/// The first line of a small repository file (a `.git` pointer, a back link), opened without
/// waiting and without following links: a link has no business here, a fifo or a socket is
/// refused rather than read, and the kind is checked on the open handle itself, so a swap
/// between the look and the open cannot turn the read into a wait or a wrong file. A first
/// line longer than the cap is refused, not truncated: a pointer is short.
#[cfg(target_os = "linux")]
fn read_repo_first_line(path: &Path) -> io::Result<String> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "cannot read {}: it is not a plain file / 無法讀取 {}：它不是一般檔案",
                path.display(),
                path.display()
            ),
        ));
    }
    let mut bytes = Vec::new();
    file.take(REPO_FILE_CAP + 1).read_to_end(&mut bytes)?;
    let end = bytes
        .iter()
        .position(|byte| *byte == b'\n')
        .unwrap_or(bytes.len());
    if end as u64 > REPO_FILE_CAP {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "cannot read {}: its first line is longer than the cap / 無法讀取 {}：其第一行超過上限",
                path.display(),
                path.display()
            ),
        ));
    }
    Ok(String::from_utf8_lossy(&bytes[..end]).into_owned())
}

/// Git is refused in one sentence: the work tree's git folder stands outside what the sandbox
/// sees. Names the missing folder and the way out: open the repository that holds it.
#[cfg(target_os = "linux")]
fn outside_refusal(root: &Path, missing: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!(
            "cannot run git in {}: its git folder {} stands outside the sandbox; open the repository that holds it / 無法在 {} 執行 git：它的 git 目錄 {} 在沙盒之外；請開啟持有它的儲存庫",
            root.display(),
            missing.display(),
            root.display(),
            missing.display()
        ),
    )
}

/// Git is refused in one sentence: the seat's `.git` does not lead back to the project's known
/// git folder (moved, edited, or forged). Names the folder it names instead, and
/// `wefton project open` with the repository that holds the known folder as the repair.
#[cfg(target_os = "linux")]
fn seat_mismatch_refusal(root: &Path, named: &Path, known: &KnownGitFolder) -> io::Error {
    // The repository to open again: the checkout above a `.git` folder, else the folder
    // itself, the same suggestion the open gate gives from a common folder.
    let project = match known.common.file_name() {
        Some(name) if name == ".git" => known
            .common
            .parent()
            .unwrap_or(known.common.as_path())
            .to_path_buf(),
        _ => known.common.clone(),
    };
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!(
            "cannot run git in {}: its .git leads to {} instead of the project's git folder {}; a moved or edited seat is not followed; run `{verify}` to verify the project again / 無法在 {} 執行 git：它的 .git 指向 {} 而非專案的 git 目錄 {}；移動或修改過的席位不會被跟隨；請執行 `{verify}` 重新驗證專案",
            root.display(),
            named.display(),
            known.common.display(),
            root.display(),
            named.display(),
            known.common.display(),
            verify = wefton_foundation::next_command::PrintedCommand::wefton(&["project", "open"])
                .flag("repo", project.to_string_lossy()),
        ),
    )
}

/// Git is refused in one sentence: the project worktree's own `.git` no longer leads to
/// the stored git folder (other path, other inode, missing, or a link). Names what it
/// names instead, and `wefton project open` as the repair. Never followed.
#[cfg(target_os = "linux")]
fn project_mismatch_refusal(root: &Path, named: &Path, known: &KnownGitFolder) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!(
            "cannot run git in {}: its .git no longer leads to the project's git folder {} (it names {}); run `{verify}` to verify it again / 無法在 {} 執行 git：它的 .git 不再指向專案的 git 目錄 {}（它指向 {}）；請執行 `{verify}` 重新驗證",
            root.display(),
            known.common.display(),
            named.display(),
            root.display(),
            known.common.display(),
            named.display(),
            verify = wefton_foundation::next_command::PrintedCommand::wefton(&["project", "open"])
                .flag("repo", root.to_string_lossy()),
        ),
    )
}

/// Git is refused in one sentence: the project worktree's own git folder (its `.git`,
/// or the root itself for a bare repository) no longer matches the stored git folder
/// (same path, other identity: restored, moved, or exchanged for another repository).
/// Names `wefton project open` with the project's real path as the repair. Never followed.
#[cfg(target_os = "linux")]
fn project_folder_refusal(root: &Path, known: &KnownGitFolder) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!(
            "cannot run git in {}: its git folder was replaced and no longer matches the project's verified git folder {}; run `{verify}` to verify it again / 無法在 {} 執行 git：它的 git 目錄已被替換，不再符合專案驗證過的 git 目錄 {}；請執行 `{verify}` 重新驗證",
            root.display(),
            known.common.display(),
            root.display(),
            known.common.display(),
            verify = wefton_foundation::next_command::PrintedCommand::wefton(&["project", "open"])
                .flag("repo", root.to_string_lossy()),
        ),
    )
}

/// Git is refused in one sentence: the project worktree's `.git` is gone, so git would
/// leave the project's verified git folder. Names `wefton project open` with the
/// project's real path as the repair. Never followed.
#[cfg(target_os = "linux")]
fn project_missing_refusal(root: &Path, known: &KnownGitFolder) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!(
            "cannot run git in {}: its .git is missing, so git would leave the project's verified git folder {}; run `{verify}` to verify it again / 無法在 {} 執行 git：它的 .git 已遺失，git 會離開專案驗證過的 git 目錄 {}；請執行 `{verify}` 重新驗證",
            root.display(),
            known.common.display(),
            root.display(),
            known.common.display(),
            verify = wefton_foundation::next_command::PrintedCommand::wefton(&["project", "open"])
                .flag("repo", root.to_string_lossy()),
        ),
    )
}

/// Git is refused in one sentence: the project worktree's `.git` is a worktree pointer
/// but the project row names no verified git folder (stored by an older wefton).
/// Names `wefton project open` as the repair. Never followed.
#[cfg(target_os = "linux")]
fn legacy_project_refusal(root: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!(
            "cannot run git in {}: its .git is a worktree pointer but the project was stored by an older wefton without a verified git folder; run `{verify}` to verify it / 無法在 {} 執行 git：它的 .git 是工作樹指標，但專案由未記錄驗證 git 目錄的舊版 wefton 儲存；請執行 `{verify}` 進行驗證",
            root.display(),
            root.display(),
            verify = wefton_foundation::next_command::PrintedCommand::wefton(&["project", "open"])
                .flag("repo", root.to_string_lossy()),
        ),
    )
}

/// Whether `folder` is the record's folder: same canonical path, same device and inode,
/// the one comparison every `.git` shape below ends in. All three are read from the
/// opened handle itself, right before git starts: the open takes no link and no
/// non-folder, so a swap between the look and the open fails closed instead of comparing
/// a stranger's identity. The canonical path comes from the handle (`/proc/self/fd`),
/// falling back to the spelled path only where no `/proc` answers.
#[cfg(target_os = "linux")]
fn used_folder_is_known(known: &KnownGitFolder, folder: &Path) -> bool {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    use std::os::unix::io::AsRawFd;
    let Ok(file) = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
        .open(folder)
    else {
        return false;
    };
    let Ok(meta) = file.metadata() else {
        return false;
    };
    if !meta.is_dir() || meta.dev() != known.dev || meta.ino() != known.ino {
        return false;
    }
    std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))
        .or_else(|_| std::fs::canonicalize(folder))
        .is_ok_and(|real| real == known.common)
}

/// Whether `root` is a bare repository itself, the same shape the discovery climb
/// accepts: git would work on the folder itself rather than on a `.git` below it.
#[cfg(target_os = "linux")]
fn is_bare_root(root: &Path) -> bool {
    root.join("HEAD").is_file() && root.join("objects").is_dir() && root.join("refs").is_dir()
}

/// The common folder to bind for the work tree at `root`, when its `.git` is a file: what the
/// file names must be the seat's own admin folder strictly below the known folder's
/// `worktrees/`, its back link must name this work tree back (so one seat cannot claim
/// another's), and its `commondir` must be the known folder itself, compared by the one
/// function (canonical path, device, inode, on the opened handle). Anything else refuses
/// git with one sentence naming the folder. On success the verified admin folder itself:
/// the one folder a repository file names that is ever bound, and only after these three
/// checks. For the project's own call a `.git` folder is compared the same way: the folder
/// git is about to use must be the record's folder, and a bare `root` counts as its own
/// folder; a missing `.git` refuses, since git would leave the verified folder. A seat's
/// own `.git` folder is its own clone, never the project's, so it is not compared. `None`
/// when nothing else is shown. Every refusal names `wefton project open` as the repair; a
/// project row without a known folder at all is an older row, whose plain folder goes on
/// as before until it is opened once, while a pointer still refuses until then.
#[cfg(target_os = "linux")]
fn seat_common_dir(
    root: &Path,
    known: Option<&KnownGitFolder>,
    project_case: bool,
    repair: Option<&str>,
) -> io::Result<Option<PathBuf>> {
    seat_common_dir_inner(root, known, project_case).map_err(|error| {
        let Some(repair) = repair else {
            return error;
        };
        let suggested = if project_case {
            root
        } else if let Some(known) = known {
            if known.common.file_name().is_some_and(|name| name == ".git") {
                known.common.parent().unwrap_or(&known.common)
            } else {
                &known.common
            }
        } else {
            return error;
        };
        let old = format!(
            "`{}`",
            wefton_foundation::next_command::PrintedCommand::wefton(&["project", "open"])
                .flag("repo", suggested.to_string_lossy())
        );
        let message = error.to_string().replace(&old, &format!("`{repair}`"));
        io::Error::new(error.kind(), message)
    })
}

#[cfg(target_os = "linux")]
fn seat_common_dir_inner(
    root: &Path,
    known: Option<&KnownGitFolder>,
    project_case: bool,
) -> io::Result<Option<PathBuf>> {
    let dotgit = root.join(".git");
    let meta = match dotgit.symlink_metadata() {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if project_case && let Some(known) = known {
                // A bare root is its own folder and compares as one; anything else lost
                // the folder git is about to use, so git starts nowhere.
                if is_bare_root(root) {
                    if !used_folder_is_known(known, root) {
                        return Err(project_folder_refusal(root, known));
                    }
                } else {
                    return Err(project_missing_refusal(root, known));
                }
            }
            return Ok(None);
        }
        Err(_) => return Err(outside_refusal(root, &dotgit)),
    };
    if meta.is_dir() {
        // The project's own folder is compared with the record; a seat's own folder is
        // its own clone and goes on, as does an older row's until it is opened once.
        if project_case
            && let Some(known) = known
            && !used_folder_is_known(known, &dotgit)
        {
            return Err(project_folder_refusal(root, known));
        }
        return Ok(None);
    }
    let pointer = read_repo_first_line(&dotgit).unwrap_or_default();
    let spelled = pointer
        .strip_prefix("gitdir:")
        .map(str::trim)
        .filter(|text| !text.is_empty());
    let Some(known) = known else {
        if project_case {
            return Err(legacy_project_refusal(root));
        }
        // Named for the sentence only; never bound, never followed.
        let named = spelled.map_or(dotgit.clone(), |text| root.join(text));
        return Err(outside_refusal(root, &named));
    };
    let mismatch = |named: &Path| {
        if project_case {
            project_mismatch_refusal(root, named, known)
        } else {
            seat_mismatch_refusal(root, named, known)
        }
    };
    let Some(spelled) = spelled else {
        return Err(mismatch(&dotgit));
    };
    let admin =
        std::fs::canonicalize(root.join(spelled)).map_err(|_| mismatch(&root.join(spelled)))?;
    let worktrees = known.common.join("worktrees");
    if admin == worktrees || !admin.starts_with(&worktrees) {
        return Err(mismatch(&admin));
    }
    let back = read_repo_first_line(&admin.join("gitdir")).map_err(|_| mismatch(&admin))?;
    // A relative back link (git 2.48+ relative worktrees) resolves against the admin folder,
    // as git resolves it; an absolute one stands on its own.
    let back_target =
        std::fs::canonicalize(admin.join(back.trim())).map_err(|_| mismatch(&admin))?;
    if back_target != dotgit {
        return Err(mismatch(&admin));
    }
    let common_text =
        read_repo_first_line(&admin.join("commondir")).map_err(|_| mismatch(&admin))?;
    let common_real = std::fs::canonicalize(admin.join(common_text.trim()))
        .map_err(|_| mismatch(&admin.join(common_text.trim())))?;
    // The one comparison: the folder git is about to use must be the record's folder,
    // canonical path, device and inode, read from the opened handle.
    if !used_folder_is_known(known, &common_real) {
        return Err(mismatch(&common_real));
    }
    Ok(Some(admin))
}

/// Git's own ceiling: absolute folders above which repository
/// discovery never climbs. Both spellings, since the climb below runs
/// on real paths while the caller spells its own.
#[cfg(target_os = "linux")]
fn ceiling_below(env: &BTreeMap<String, String>) -> Vec<PathBuf> {
    env.get("GIT_CEILING_DIRECTORIES")
        .map(|value| {
            value
                .split(':')
                .filter(|entry| entry.starts_with('/'))
                .flat_map(|entry| {
                    let spelled = lexical(Path::new(entry));
                    let mut out = vec![spelled.clone()];
                    if let Ok(real) = std::fs::canonicalize(&spelled)
                        && real != spelled
                    {
                        out.push(real);
                    }
                    out
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The repository git would work on from `real`: the nearest folder at or
/// above it that holds a `.git`, or the folder itself when it is a bare
/// repository. The climb stops below a ceiling entry, as git's own
/// discovery does: a plain folder under a checkout (a test's temporary
/// folder, `TMPDIR` inside a repository) is no repository. `None` when
/// there is no repository: the command runs directly.
#[cfg(target_os = "linux")]
fn repository_root(real: &Path, ceiling: &[PathBuf]) -> Option<PathBuf> {
    let mut first = true;
    for dir in real.ancestors() {
        if ceiling.iter().any(|stop| dir == stop) {
            return None;
        }
        if dir.join(".git").symlink_metadata().is_ok() {
            return Some(dir.to_path_buf());
        }
        if first {
            first = false;
            // A bare repository holds no `.git`; it is the git folder itself.
            if dir.join("HEAD").is_file()
                && dir.join("objects").is_dir()
                && dir.join("refs").is_dir()
            {
                return Some(dir.to_path_buf());
            }
        }
    }
    None
}

/// Held while wefton alone fills a folder; see [`filling`].
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub struct Filling(std::path::PathBuf);

impl Drop for Filling {
    fn drop(&mut self) {
        #[cfg(target_os = "linux")]
        if let Ok(mut folders) = FILLING.lock()
            && let Some(at) = folders.iter().position(|folder| *folder == self.0)
        {
            folders.swap_remove(at);
        }
    }
}

/// Say that wefton alone fills `folder`, which has to be an existing empty folder now. Until
/// the answer is dropped, git in it runs directly, with no system, user or template
/// settings and no hooks. The caller drops it before any agent can write there.
pub fn filling(folder: &Path) -> io::Result<Filling> {
    let real = folder.canonicalize()?;
    if std::fs::read_dir(&real)?.next().is_some() {
        return Err(io::Error::new(
            io::ErrorKind::DirectoryNotEmpty,
            "the folder is not empty / 目錄不是空的",
        ));
    }
    #[cfg(target_os = "linux")]
    FILLING
        .lock()
        .map_err(|_| io::Error::other("folder registry unavailable / 目錄登記無法使用"))?
        .push(real.clone());
    Ok(Filling(real))
}

/// Insert `--no-pager` before the subcommand and `--no-ext-diff` (plus
/// `--no-textconv` when `suppress_textconv`) after diff-showing commands
/// (`diff`, `diff-tree`, `diff-index`, `diff-files`, `show`, `log`,
/// `whatchanged`, `stash show`) and `blame`. Converts caller `--ext-diff`
/// (and `--textconv` when suppressed) before `--` to their negations.
#[cfg(target_os = "linux")]
fn harden_diff_and_pager_args(args: Vec<OsString>, suppress_textconv: bool) -> Vec<OsString> {
    use wefton_execution_ports::process::{direct_git_shows_diff, git_subcommand_at};
    let spelled: Vec<_> = args.iter().map(|arg| arg.to_string_lossy()).collect();
    let refs: Vec<&str> = spelled.iter().map(|word| word.as_ref()).collect();
    let at = git_subcommand_at(&refs);
    if at >= args.len() {
        return args;
    }
    let sub = refs[at];
    let second = refs.get(at + 1).copied();
    let sub_shows_diff = direct_git_shows_diff(sub);
    let is_stash_show = sub == "stash" && second == Some("show");
    let is_diff = sub_shows_diff || is_stash_show;
    let is_blame = sub == "blame";
    drop(refs);
    drop(spelled);
    let mut out = Vec::with_capacity(args.len() + 4);
    let mut options = true;
    for (index, arg) in args.into_iter().enumerate() {
        if index == at {
            out.push("--no-pager".into());
        }
        let word = arg.to_str().map(str::to_owned);
        if is_diff && options && word.as_deref() == Some("--ext-diff") {
            out.push("--no-ext-diff".into());
        } else if (is_diff || is_blame)
            && suppress_textconv
            && options
            && word.as_deref() == Some("--textconv")
        {
            out.push("--no-textconv".into());
        } else {
            out.push(arg);
        }
        if (index == at && sub_shows_diff) || (index == at + 1 && is_stash_show) {
            out.push("--no-ext-diff".into());
            if suppress_textconv {
                out.push("--no-textconv".into());
            }
        } else if index == at && is_blame && suppress_textconv {
            out.push("--no-textconv".into());
        }
        if word.as_deref() == Some("--") {
            options = false;
        }
    }
    out
}

/// The direct way for a folder only wefton has written: nothing from the machine, the user
/// or a template, and no program that a setting could name.
#[cfg(target_os = "linux")]
fn neutral(args: Vec<OsString>, env: &BTreeMap<String, String>) -> HostGit {
    use wefton_execution_ports::process::{
        DIRECT_GIT_NEUTER_SETTINGS, direct_git_shows_diff, git_subcommand_at,
    };
    let display_args = crate::git_drivers::user_display_args(&args);
    let mut kept: BTreeMap<String, String> = env
        .iter()
        .filter(|(name, _)| name.starts_with("GIT_") || name.starts_with("LC_") || *name == "LANG")
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    for (name, value) in [
        ("PATH", "/usr/local/bin:/usr/bin:/bin"),
        ("HOME", "/nonexistent"),
        ("GIT_CONFIG_NOSYSTEM", "1"),
        ("GIT_CONFIG_GLOBAL", "/dev/null"),
        ("GIT_ATTR_NOSYSTEM", "1"),
        ("GIT_TEMPLATE_DIR", ""),
        ("GIT_TERMINAL_PROMPT", "0"),
    ] {
        kept.insert(name.into(), value.into());
    }
    for key in [
        "GIT_SSH",
        "GIT_SSH_COMMAND",
        "GIT_ASKPASS",
        "GIT_EXTERNAL_DIFF",
        "GIT_PAGER",
        "GIT_EDITOR",
        "GIT_SEQUENCE_EDITOR",
        "GIT_PROXY_COMMAND",
        "GIT_EXEC_PATH",
        "GIT_CONFIG_PARAMETERS",
    ] {
        kept.remove(key);
    }
    // The subcommand past leading `-C`/`-c` options: a leading option
    // never hides it from the flags below.
    let spelled: Vec<_> = args.iter().map(|arg| arg.to_string_lossy()).collect();
    let refs: Vec<&str> = spelled.iter().map(|word| word.as_ref()).collect();
    let command = git_subcommand_at(&refs);
    let shows_diff = refs
        .get(command)
        .is_some_and(|subcommand| direct_git_shows_diff(subcommand));
    // Settings given by the caller come first, so the one shared neuter
    // list has the last word.
    let mut all = args;
    if command >= all.len() {
        // No subcommand (a flag-only word like `--version`): the
        // settings stand first and no pager flag is added; after the
        // flags git would misread them.
        let mut first: Vec<OsString> = vec!["-c".into(), "core.hooksPath=/dev/null".into()];
        for config in DIRECT_GIT_NEUTER_SETTINGS {
            first.extend(["-c".into(), OsString::from(config)]);
        }
        first.append(&mut all);
        all = first;
    } else {
        let mut rest = all.split_off(command);
        all.push("--no-pager".into());
        all.extend(["-c".into(), "core.hooksPath=/dev/null".into()]);
        for config in DIRECT_GIT_NEUTER_SETTINGS {
            all.extend(["-c".into(), OsString::from(config)]);
        }
        if shows_diff {
            // `rest` holds the subcommand: `shows_diff` is only true past a word.
            all.push(rest.remove(0));
            all.push("--no-ext-diff".into());
            all.push("--no-textconv".into());
            // A caller `--ext-diff`/`--textconv` would stand after the
            // negations and win (git is last-wins), so it becomes its
            // negation instead, like `neuter_words`: past `--` words are
            // pathspecs and stay untouched.
            let mut options = true;
            for arg in rest {
                let word = arg.to_str();
                let dashed = word == Some("--");
                if options && word == Some("--ext-diff") {
                    all.push("--no-ext-diff".into());
                } else if options && word == Some("--textconv") {
                    all.push("--no-textconv".into());
                } else {
                    all.push(arg);
                }
                if dashed {
                    options = false;
                }
            }
        } else {
            all.extend(rest);
        }
    }
    let neutralization = crate::git_drivers::build_neutralization(
        Path::new("/"),
        Path::new(""),
        &[],
        &crate::git_drivers::MergedConfig::default(),
        env,
    );
    crate::git_drivers::apply_config_overrides(&mut kept, &neutralization.overrides);
    HostGit {
        program: "git".into(),
        args: all,
        env: kept,
        confined: false,
        #[cfg(target_os = "linux")]
        filter: None,
        neutralized_filters: neutralization.neutralized_filters,
        neutralized_merge_drivers: neutralization.neutralized_merge_drivers,
        display_args,
    }
}

/// Discover repository root and admin folder(s) on non-Linux platforms so
/// `GIT_CONFIG_COUNT` neutralization runs there too.
#[cfg(not(target_os = "linux"))]
fn non_linux_repo_admins(
    cwd: &Path,
    args: &[OsString],
    env: &BTreeMap<String, String>,
) -> (PathBuf, Vec<PathBuf>) {
    let mut effective = if cwd.as_os_str().is_empty() {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
    } else if cwd.is_absolute() {
        cwd.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|b| b.join(cwd))
            .unwrap_or_else(|_| cwd.to_path_buf())
    };
    let mut explicit_git_dir: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        let word = args[i].to_string_lossy();
        match word.as_ref() {
            "-C" => {
                if let Some(next) = args.get(i + 1) {
                    effective = effective.join(next);
                }
                i += 2;
            }
            "-c" | "--config" | "--work-tree" => {
                i += 2;
            }
            "--git-dir" => {
                if let Some(next) = args.get(i + 1) {
                    explicit_git_dir = Some(effective.join(next));
                }
                i += 2;
            }
            _ => {
                if let Some(val) = word.strip_prefix("--git-dir=") {
                    explicit_git_dir = Some(effective.join(val));
                    i += 1;
                } else if word.starts_with('-') {
                    i += 1;
                } else {
                    break;
                }
            }
        }
    }
    if explicit_git_dir.is_none()
        && let Some(val) = env.get("GIT_DIR")
    {
        explicit_git_dir = Some(effective.join(val));
    }
    let mut admins = Vec::new();
    if let Some(dir) = explicit_git_dir
        && dir.is_dir()
    {
        admins.push(dir);
    } else {
        for ancestor in effective.ancestors() {
            let dotgit = ancestor.join(".git");
            if dotgit.is_dir() {
                admins.push(dotgit);
                break;
            } else if dotgit.is_file() {
                if let Ok(text) = std::fs::read_to_string(&dotgit)
                    && let Some(first) = text.lines().next()
                    && let Some(rest) = first.strip_prefix("gitdir:")
                {
                    let admin = ancestor.join(rest.trim());
                    if admin.is_dir() {
                        if let Ok(common_txt) = std::fs::read_to_string(admin.join("commondir"))
                            && let Some(common_line) = common_txt.lines().next()
                        {
                            let common = admin.join(common_line.trim());
                            if common.is_dir() {
                                admins.push(common);
                            }
                        }
                        admins.push(admin);
                    }
                }
                break;
            }
        }
    }
    (effective, admins)
}

/// Prepare `git <args>` started in `cwd` with the environment `env`, for the repository
/// `repo` says it runs for: a seat's worktree verifies against the project's known git
/// folder before git is confined, and a folder wefton itself just made (or a
/// repository-free command) runs without one. There is no default: every caller names its
/// repository with one of the four [`GitRepo`] constructors.
///
/// [`GitRepo`]: wefton_foundation::git_repo::GitRepo
pub fn host_git<I, S>(
    cwd: &Path,
    args: I,
    env: &BTreeMap<String, String>,
    repo: &wefton_foundation::git_repo::GitRepo,
) -> io::Result<HostGit>
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    let args: Vec<OsString> = args.into_iter().map(Into::into).collect();
    refuse_nul_in_env(env)?;
    #[cfg(target_os = "linux")]
    return {
        let known = known_from_repo(repo);
        let project_case = matches!(
            repo.case(),
            wefton_foundation::git_repo::GitRepoCase::Project
        );
        confined_or_direct(
            cwd,
            args,
            env,
            known.as_ref(),
            project_case,
            repo.reopen_command(),
        )
    };
    #[cfg(not(target_os = "linux"))]
    {
        let _ = repo;
        let display_args = crate::git_drivers::user_display_args(&args);
        let mut direct_env = without_relative_search(env);
        let (effective_root, admins) = non_linux_repo_admins(cwd, &args, env);
        let merged = crate::git_drivers::collect_merged_config(&admins, env).map_err(|error| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "cannot run git in {}: cannot verify git settings: {error} / 無法在 {} 執行 git：無法驗證 git 設定：{error}",
                    effective_root.display(),
                    effective_root.display()
                ),
            )
        })?;
        let neutralization = crate::git_drivers::build_neutralization(
            &effective_root,
            Path::new(""),
            &admins,
            &merged,
            env,
        );
        crate::git_drivers::apply_config_overrides(&mut direct_env, &neutralization.overrides);
        Ok(HostGit {
            program: "git".into(),
            args: neuter_words("core.hooksPath=/dev/null".into(), &args),
            env: direct_env,
            confined: false,
            neutralized_filters: neutralization.neutralized_filters,
            neutralized_merge_drivers: neutralization.neutralized_merge_drivers,
            display_args,
        })
    }
}

// A caller bug, refused before anything is prepared: a NUL byte in the
// environment would fail the spawn on the direct path, and would be
// silently dropped on the confined path. The text matches the spawn
// failure exactly, so callers see one refusal either way.
fn refuse_nul_in_env(env: &BTreeMap<String, String>) -> io::Result<()> {
    for (key, value) in env {
        if key.contains('\0') || value.contains('\0') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "nul byte found in provided data",
            ));
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn confined_or_direct(
    cwd: &Path,
    args: Vec<OsString>,
    env: &BTreeMap<String, String>,
    known: Option<&KnownGitFolder>,
    project_case: bool,
    repair: Option<&str>,
) -> io::Result<HostGit> {
    confined_or_direct_with(
        cwd,
        args,
        env,
        known,
        project_case,
        repair,
        bubblewrap_usable(),
    )
}

/// [`confined_or_direct`] with the sandbox answer given: unit tests pin
/// both arms without touching the machine's bubblewrap.
#[cfg(target_os = "linux")]
fn confined_or_direct_with(
    cwd: &Path,
    args: Vec<OsString>,
    env: &BTreeMap<String, String>,
    known: Option<&KnownGitFolder>,
    project_case: bool,
    repair: Option<&str>,
    usable: bool,
) -> io::Result<HostGit> {
    if reads_no_repository(&args) {
        return Ok(HostGit {
            program: "git".into(),
            args,
            env: without_relative_search(env),
            confined: false,
            #[cfg(target_os = "linux")]
            filter: None,
            neutralized_filters: Vec::new(),
            neutralized_merge_drivers: Vec::new(),
            display_args: Vec::new(),
        });
    }
    if let Some(workspace) = Workspace::of(cwd, &args, env, known, project_case, repair)? {
        // With a working sandbox, a call that reads another repository
        // is confined by what the call is — its subcommand alone — never
        // by reading its words: no source spelling (`=` in the path, an
        // option-looking word) can dodge the sandbox into the neutral
        // way. Without a sandbox the word scan below still governs, so a
        // fill from outside the data folders keeps working there.
        if usable && reads_another_repository(&args) {
            return workspace.confine(args, env);
        }
        return if runs_nothing(&args) || workspace.only_wefton_wrote(&args) {
            Ok(neutral(args, env))
        } else if !usable {
            // No working sandbox on this machine: a repository command
            // is refused with the one sentence naming bubblewrap and the
            // repair, instead of running the repository's filters, merge
            // drivers and text conversion directly. Only test builds keep
            // a direct way, below the test's own temporary folder.
            test_direct_or_refuse(&workspace, args, env)
        } else {
            workspace.confine(args, env)
        };
    }
    Ok(HostGit {
        program: "git".into(),
        args,
        env: without_relative_search(env),
        confined: false,
        #[cfg(target_os = "linux")]
        filter: None,
        neutralized_filters: Vec::new(),
        neutralized_merge_drivers: Vec::new(),
        display_args: Vec::new(),
    })
}

/// Git is refused in one sentence: no sandbox can start on this machine,
/// so a repository command never runs directly. Names bubblewrap and the
/// repair: install the package, or on Ubuntu 24.04+ allow bwrap user
/// namespaces with a persistent AppArmor profile, then rerun `wefton
/// setup`. Starts with `cannot run git in` like the other boundary
/// refusals, so the runners show it as the message itself.
#[cfg(target_os = "linux")]
fn no_sandbox_refusal(root: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!(
            "cannot run git in {}: bubblewrap is missing or cannot start a sandbox on this machine, so this repository command is refused; install the bubblewrap package (`sudo apt update && sudo apt install bubblewrap`), or on Ubuntu 24.04+ where AppArmor denies user namespaces allow bwrap with a persistent AppArmor profile, then rerun `wefton setup` / 無法在 {} 執行 git：這台機器缺少 bubblewrap 或無法啟動沙盒，因此拒絕執行這個儲存庫指令；請安裝 bubblewrap 套件（`sudo apt update && sudo apt install bubblewrap`），或在 AppArmor 阻擋使用者命名空間的 Ubuntu 24.04 以上版本為 bwrap 設定永久 AppArmor 設定檔，然後重新執行 `wefton setup`",
            root.display(),
            root.display()
        ),
    )
}

/// The test-only direct way below [`std::env::temp_dir`], kept so the test
/// suite runs on machines where bubblewrap cannot start. Present only in
/// test builds; the release build refuses instead, whatever variable is
/// set. `release_build_has_no_direct_door` proves the sentinel below is
/// absent from a build without the door.
#[cfg(all(
    target_os = "linux",
    any(feature = "test-runtime", feature = "test-door", test)
))]
#[used]
#[allow(dead_code)]
static TEST_DIRECT_DOOR: &str = "wefton-test-direct-git-door-below-tempdir-v1";

/// The test's own temporary folders: the system one plus cargo's
/// per-test-target scratch (`<target>/tmp`, what tests address through
/// `CARGO_TARGET_TMPDIR`) plus the exe-relative scratch below this test
/// binary's own folder (`<target>/<profile>/deps`, what tests address
/// through `tempfile::tempdir_in` of that folder), all derived from this
/// very test binary without reading any variable. The binary runs from
/// `<target>/<profile>/deps`, three levels below the target folder;
/// anything else is no cargo layout and adds nothing. The system folder
/// is the fixed `/tmp`, never `TMPDIR`: a suite run under a foreign
/// `TMPDIR` must not widen the direct door to every repository below it.
#[cfg(all(
    target_os = "linux",
    any(feature = "test-runtime", feature = "test-door", test)
))]
fn test_temp_roots() -> Vec<PathBuf> {
    let mut roots = vec![PathBuf::from("/tmp")];
    if let Ok(exe) = std::env::current_exe()
        && exe
            .parent()
            .is_some_and(|deps| deps.file_name().is_some_and(|name| name == "deps"))
        && let Some(target) = exe.ancestors().nth(3)
    {
        roots.push(target.join("tmp"));
        if let Some(deps) = exe.parent() {
            roots.push(deps.to_path_buf());
        }
    }
    roots
}

/// Whether `root` lies at or below one of the test's own temporary
/// folders: both sides by real path, so a link cannot smuggle another
/// folder in.
#[cfg(all(
    target_os = "linux",
    any(feature = "test-runtime", feature = "test-door", test)
))]
fn below_test_temp(root: &Path) -> bool {
    let Ok(root) = root.canonicalize() else {
        return false;
    };
    test_temp_roots().iter().any(|temp| {
        temp.canonicalize()
            .is_ok_and(|temp| root == temp || root.starts_with(&temp))
    })
}

/// Whether the ref writer may run directly in `cwd`: only in test builds
/// below the test's own temporary folders, the git test door's scope.
/// Production keeps refusing without a sandbox.
#[cfg(all(
    target_os = "linux",
    any(feature = "test-runtime", feature = "test-door", test)
))]
pub(crate) fn ref_writer_may_run_direct(cwd: &Path) -> bool {
    below_test_temp(cwd)
}

/// Whether the ref writer may run directly in `cwd`: never without the
/// test door, whatever folder it names.
#[cfg(all(
    target_os = "linux",
    not(any(feature = "test-runtime", test)),
    not(feature = "test-door")
))]
pub(crate) fn ref_writer_may_run_direct(cwd: &Path) -> bool {
    let _ = cwd;
    false
}

/// No working sandbox on this machine: a repository command is refused,
/// except in test builds below the test's own temporary folder, where
/// the neutered direct way keeps the suite running. The environment is
/// scrubbed but answers the caller's own search path.
#[cfg(all(
    target_os = "linux",
    any(feature = "test-runtime", feature = "test-door", test)
))]
fn test_direct_or_refuse(
    workspace: &Workspace,
    args: Vec<OsString>,
    env: &BTreeMap<String, String>,
) -> io::Result<HostGit> {
    if below_test_temp(&workspace.root) {
        let display_args = crate::git_drivers::user_display_args(&args);
        let subcommand_name = args
            .get(command_at(&args))
            .map(|word| word.to_string_lossy().into_owned())
            .unwrap_or_else(|| "git".to_owned());
        let admins = workspace.discover_admins(env, &subcommand_name)?;
        let admin_paths: Vec<PathBuf> = admins.iter().map(|admin| admin.path.clone()).collect();
        let merged =
            crate::git_drivers::collect_merged_config(&admin_paths, env).map_err(|error| {
                io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!(
                        "cannot run git in {}: git {subcommand_name} refused: cannot verify git settings: {error} / 無法在 {} 執行 git：已拒絕 git {subcommand_name}：無法驗證 git 設定：{error}",
                        workspace.root.display(),
                        workspace.root.display()
                    ),
                )
            })?;
        let neutralization = crate::git_drivers::build_neutralization(
            &workspace.root,
            &workspace.data,
            &admin_paths,
            &merged,
            env,
        );
        let mut kept = fallback_env(env);
        crate::git_drivers::apply_config_overrides(&mut kept, &neutralization.overrides);
        let hardened = harden_diff_and_pager_args(args, !neutralization.has_allowed_textconv);
        return Ok(HostGit {
            program: "git".into(),
            args: neuter_words("core.hooksPath=/dev/null".into(), &hardened),
            env: kept,
            confined: false,
            filter: None,
            neutralized_filters: neutralization.neutralized_filters,
            neutralized_merge_drivers: neutralization.neutralized_merge_drivers,
            display_args,
        });
    }
    Err(no_sandbox_refusal(&workspace.root))
}

/// No working sandbox on this machine: a repository command is refused
/// with the one sentence naming bubblewrap and the repair. There is no
/// other way here, whatever variable is set.
#[cfg(all(
    target_os = "linux",
    not(any(feature = "test-runtime", test)),
    not(feature = "test-door")
))]
fn test_direct_or_refuse(
    workspace: &Workspace,
    _args: Vec<OsString>,
    _env: &BTreeMap<String, String>,
) -> io::Result<HostGit> {
    Err(no_sandbox_refusal(&workspace.root))
}

/// A relative folder in `PATH` is read from the start folder, which may hold files that
/// an agent wrote, so only absolute ones are searched.
fn without_relative_search(env: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut env = env.clone();
    if let Some(path) = env.get_mut("PATH") {
        let kept: Vec<_> = std::env::split_paths(path.as_str())
            .filter(|dir| dir.is_absolute())
            .collect();
        if let Ok(joined) = std::env::join_paths(kept) {
            *path = joined.to_string_lossy().into_owned();
        }
    }
    env
}

/// The bubblewrap program `confine` would use: the system one when
/// present, else whatever `bwrap` names on the search path. One
/// function serves the probe and the launch, so they cannot disagree.
#[cfg(target_os = "linux")]
fn bwrap_program() -> &'static str {
    ["/usr/bin/bwrap", "/usr/local/bin/bwrap"]
        .into_iter()
        .find(|path| Path::new(path).is_file())
        .unwrap_or("bwrap")
}

/// Whether `program` can actually sandbox a git command: it answers
/// `--version` as bubblewrap (a silent stand-in that just exits zero
/// does not; compared by output, not by exit code alone), and it runs
/// a sandbox shaped like the confined git one to a clean exit. A bare
/// `bwrap --ro-bind / /` is not enough: a box that runs that shape but
/// refuses the namespaces, the filter or the limits the git shape
/// needs would confine every git command only to fail it, so git runs
/// directly there instead.
#[cfg(target_os = "linux")]
fn bubblewrap_usable_at(program: &str) -> bool {
    let version = std::process::Command::new(program)
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .output();
    let Ok(version) = version else {
        return false;
    };
    if !version.status.success() || !String::from_utf8_lossy(&version.stdout).contains("bubblewrap")
    {
        return false;
    }
    probe_git_inside(program, Path::new("/usr/bin/true"), &[])
}

/// Whether bubblewrap on this machine can actually sandbox a command,
/// probed once per process. Tests pin both answers: confinement where
/// it can, the bubblewrap refusal where it cannot.
#[cfg(target_os = "linux")]
pub fn bubblewrap_usable() -> bool {
    static USABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *USABLE.get_or_init(|| bubblewrap_usable_at(bwrap_program()))
}

/// The environment a repository git command sees: the caller's `GIT_*`,
/// locale and language (so an ordinary call honors a repository
/// redirect), with the machine's and the person's settings pinned away
/// (so a redirecting config is ignored). One recipe serves the sandbox
/// and the direct fallback, so the two paths can never disagree.
#[cfg(target_os = "linux")]
fn kept_env(env: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut kept: BTreeMap<String, String> = env
        .iter()
        .filter(|(key, _)| {
            key.starts_with("GIT_") || key.starts_with("LC_") || key.as_str() == "LANG"
        })
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    for (key, value) in [
        ("PATH", "/usr/local/bin:/usr/bin:/bin"),
        ("HOME", "/tmp"),
        ("GIT_CONFIG_NOSYSTEM", "1"),
        ("GIT_CONFIG_GLOBAL", "/dev/null"),
        ("GIT_ATTR_NOSYSTEM", "1"),
        ("GIT_TERMINAL_PROMPT", "0"),
    ] {
        kept.insert(key.into(), value.into());
    }
    for key in [
        "GIT_SSH",
        "GIT_SSH_COMMAND",
        "GIT_ASKPASS",
        "GIT_EXTERNAL_DIFF",
        "GIT_PAGER",
        "GIT_EDITOR",
        "GIT_SEQUENCE_EDITOR",
        "GIT_PROXY_COMMAND",
        "GIT_EXEC_PATH",
        "GIT_CONFIG_PARAMETERS",
    ] {
        kept.remove(key);
    }
    kept
}

/// The test-door environment, where no sandbox can run: the scrubbed
/// recipe, but the caller's own search path (absolute folders only),
/// as on Windows, so the caller's git answers there too. Without a
/// usable caller path the scrubbed default stands, as before. Every
/// other pin stays: the door answers the same git with the same
/// blindness to the machine and the person.
#[cfg(all(
    target_os = "linux",
    any(feature = "test-runtime", feature = "test-door", test)
))]
fn fallback_env(env: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut kept = kept_env(env);
    if let Some(path) = env.get("PATH") {
        let filtered =
            without_relative_search(&BTreeMap::from([("PATH".to_string(), path.clone())]));
        if let Some(filtered) = filtered.get("PATH")
            && !filtered.is_empty()
        {
            kept.insert("PATH".to_string(), filtered.clone());
        }
    }
    kept
}

/// `path` without `.` and `..`, without reading the file system.
#[cfg(target_os = "linux")]
fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

#[cfg(target_os = "linux")]
struct Workspace {
    /// The only writable folder inside the sandbox, by its real path.
    root: PathBuf,
    /// The same folder as the caller spelled it, when that differs.
    spelled: Option<PathBuf>,
    data: PathBuf,
    cwd: PathBuf,
    /// The project's known git folder, kept only when `root` is a seat's worktree whose `.git`
    /// verified against it; the one folder beside the workspace the sandbox may see.
    known: Option<KnownGitFolder>,
    /// The seat's own admin folder below the known one, kept only after the back link and
    /// the `commondir` verified it; git reads its index and refs and writes its locks there.
    seat_admin: Option<PathBuf>,
}

/// What kind of git subcommand is running (governs the narrow Wall 1 exception).
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SubcommandKind {
    Ordinary,
    WorktreeAdd,
    Submodule,
}

/// Role of one git admin folder in reach.
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AdminKind {
    Primary,
    WorktreeAdmin,
    ModuleAdmin,
}

/// One git admin folder discovered in reach of a confined command.
#[cfg(target_os = "linux")]
#[derive(Debug, Clone)]
pub(crate) struct AdminTarget {
    pub path: PathBuf,
    pub kind: AdminKind,
}

/// Existing instruction entries bound read-only in every git admin folder
/// by Wall 1. Absent entries are left absent: nothing of ours ever creates
/// files or folders inside a person's `.git`.
#[cfg(target_os = "linux")]
pub(crate) const WALL1_RO_ENTRIES: &[&str] = &[
    "config",
    "config.worktree",
    "commondir",
    "gitdir",
    "hooks",
    "info",
];

/// Bounds of the admin discovery below: at most 512 worktree entries per
/// admin folder, 512 visited module entries, depth 16. A breached bound
/// refuses the confined command by name instead of protecting half.
#[cfg(target_os = "linux")]
const WALL1_DISCOVERY_LIMIT: usize = 512;
#[cfg(target_os = "linux")]
const WALL1_DISCOVERY_DEPTH: usize = 16;

/// Refuse the confined command because a Wall 1 discovery bound was
/// breached: the message names the command, so the person knows what to run
/// themselves. Starts with `cannot run git in` like the other boundary
/// refusals, so the runners show it as the message itself.
#[cfg(target_os = "linux")]
fn discovery_refusal(root: &Path, subcommand: &str, what: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!(
            "cannot run git in {}: git {subcommand} refused: {what}; split the repository or run this step yourself / 無法在 {} 執行 git：已拒絕 git {subcommand}：{what}；請拆分儲存庫或親自執行此步驟",
            root.display(),
            root.display()
        ),
    )
}

/// Classify the git subcommand for the narrow Wall 1 exception.
#[cfg(target_os = "linux")]
fn subcommand_kind(args: &[OsString]) -> SubcommandKind {
    use wefton_execution_ports::process::git_subcommand_at;
    let spelled: Vec<_> = args.iter().map(|arg| arg.to_string_lossy()).collect();
    let refs: Vec<&str> = spelled.iter().map(|word| word.as_ref()).collect();
    let at = git_subcommand_at(&refs);
    match (refs.get(at).copied(), refs.get(at + 1).copied()) {
        (Some("worktree"), Some("add")) => SubcommandKind::WorktreeAdd,
        (Some("submodule"), _) => SubcommandKind::Submodule,
        _ => SubcommandKind::Ordinary,
    }
}

/// Recursively discover existing submodule git admin directories under `modules_dir`.
/// Fail-closed: a breached bound is an error, never a silent truncation.
#[cfg(target_os = "linux")]
fn discover_module_admins(
    modules_dir: &Path,
    out: &mut std::collections::BTreeMap<PathBuf, AdminKind>,
    root: &Path,
    subcommand: &str,
) -> io::Result<()> {
    let mut stack = vec![(modules_dir.to_path_buf(), 0usize)];
    let mut visited = 0usize;
    while let Some((dir, depth)) = stack.pop() {
        if depth > WALL1_DISCOVERY_DEPTH {
            return Err(discovery_refusal(
                root,
                subcommand,
                "submodule nesting exceeds depth 16",
            ));
        }
        if visited >= WALL1_DISCOVERY_LIMIT {
            return Err(discovery_refusal(
                root,
                subcommand,
                "more than 512 submodule folders",
            ));
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            visited += 1;
            if visited > WALL1_DISCOVERY_LIMIT {
                return Err(discovery_refusal(
                    root,
                    subcommand,
                    "more than 512 submodule folders",
                ));
            }
            let path = entry.path();
            let Ok(meta) = path.symlink_metadata() else {
                continue;
            };
            if !meta.is_dir() || meta.is_symlink() {
                continue;
            }
            let is_admin = path.join("HEAD").symlink_metadata().is_ok()
                || path.join("config").symlink_metadata().is_ok()
                || (path
                    .join("objects")
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_dir())
                    && path
                        .join("refs")
                        .symlink_metadata()
                        .is_ok_and(|m| m.is_dir()));
            if is_admin {
                let canon = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
                out.entry(canon).or_insert(AdminKind::ModuleAdmin);
                let nested = path.join("modules");
                if nested
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_dir() && !m.is_symlink())
                {
                    stack.push((nested, depth + 1));
                }
            } else {
                stack.push((path, depth + 1));
            }
        }
    }
    Ok(())
}

/// Add a primary git admin folder plus all of its existing `worktrees/<id>`
/// and `modules/**` admin folders. Fail-closed: a breached bound refuses
/// the confined command by name instead of protecting half.
#[cfg(target_os = "linux")]
fn add_admin_with_children(
    admin: &Path,
    kind: AdminKind,
    out: &mut std::collections::BTreeMap<PathBuf, AdminKind>,
    root: &Path,
    subcommand: &str,
) -> io::Result<()> {
    let Ok(meta) = admin.symlink_metadata() else {
        return Ok(());
    };
    if !meta.is_dir() || meta.is_symlink() {
        return Ok(());
    }
    let canon = std::fs::canonicalize(admin).unwrap_or_else(|_| admin.to_path_buf());
    out.entry(canon.clone()).or_insert(kind);
    let worktrees = canon.join("worktrees");
    if worktrees
        .symlink_metadata()
        .is_ok_and(|m| m.is_dir() && !m.is_symlink())
        && let Ok(entries) = std::fs::read_dir(&worktrees)
    {
        let mut seen = 0usize;
        for entry in entries.flatten() {
            seen += 1;
            if seen > WALL1_DISCOVERY_LIMIT {
                return Err(discovery_refusal(
                    root,
                    subcommand,
                    "more than 512 linked worktrees",
                ));
            }
            let wt = entry.path();
            if wt
                .symlink_metadata()
                .is_ok_and(|m| m.is_dir() && !m.is_symlink())
            {
                let wt_canon = std::fs::canonicalize(&wt).unwrap_or(wt);
                out.entry(wt_canon.clone())
                    .or_insert(AdminKind::WorktreeAdmin);
                let wt_modules = wt_canon.join("modules");
                if wt_modules
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_dir() && !m.is_symlink())
                {
                    discover_module_admins(&wt_modules, out, root, subcommand)?;
                }
            }
        }
    }
    let modules = canon.join("modules");
    if modules
        .symlink_metadata()
        .is_ok_and(|m| m.is_dir() && !m.is_symlink())
    {
        discover_module_admins(&modules, out, root, subcommand)?;
    }
    Ok(())
}

/// Emit Wall 1 mounts for every git admin folder in reach, symlink targets
/// inside the workspace/admin, and `core.hooksPath` / `include.path` entries
/// pointing strictly into the worktree. Every admin folder is bound onto
/// itself first so it cannot be renamed away.
#[cfg(target_os = "linux")]
fn emit_wall1_mounts(
    args: &mut Vec<OsString>,
    root: &Path,
    spelled: Option<&Path>,
    admins: &[AdminTarget],
    subcommand: SubcommandKind,
    ro_symlink_targets: &[PathBuf],
    ro_worktree_instructions: &[PathBuf],
) {
    let root_canon = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let bind_with_spelled = |args: &mut Vec<OsString>, flag: &str, path: &Path| {
        args.extend([flag.into(), path.into(), path.into()]);
        if let Some(sp) = spelled
            && let Ok(rel) = path.strip_prefix(&root_canon)
        {
            let mirror = sp.join(rel);
            if mirror != path {
                args.extend([flag.into(), path.into(), mirror.into()]);
            }
        }
    };
    let mut ro_bound = std::collections::BTreeSet::new();
    for admin in admins {
        if !admin.path.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            continue;
        }
        // Make each admin folder a mount point of its own so it cannot be renamed away.
        bind_with_spelled(args, "--bind", &admin.path);
        for &name in WALL1_RO_ENTRIES {
            if admin.kind == AdminKind::ModuleAdmin
                && subcommand == SubcommandKind::Submodule
                && name == "config"
            {
                continue;
            }
            let sub = admin.path.join(name);
            let Ok(meta) = sub.symlink_metadata() else {
                continue;
            };
            if meta.is_symlink() {
                // Do not touch a symlink: an existing link is the person's
                // own and stays as it is, while targets inside the
                // workspace/admin are bound read-only below.
                continue;
            }
            bind_with_spelled(args, "--ro-bind", &sub);
            ro_bound.insert(sub);
        }
        // Existing objects/info/alternates file stays read-only too.
        let alternates = admin.path.join("objects/info/alternates");
        if alternates
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && !m.is_symlink())
        {
            bind_with_spelled(args, "--ro-bind", &alternates);
            ro_bound.insert(alternates);
        }
    }
    let safe_ro_target = |target: &Path| -> bool {
        if !target.symlink_metadata().is_ok() {
            return false;
        }
        let Ok(canon) = std::fs::canonicalize(target) else {
            return false;
        };
        if root_canon.starts_with(&canon) {
            return false;
        }
        if admins
            .iter()
            .any(|adm| adm.path == canon || adm.path.starts_with(&canon))
        {
            return false;
        }
        canon.starts_with(&root_canon) || admins.iter().any(|adm| canon.starts_with(&adm.path))
    };
    for target in ro_symlink_targets.iter().chain(ro_worktree_instructions) {
        if safe_ro_target(target)
            && let Ok(canon) = std::fs::canonicalize(target)
            && ro_bound.insert(canon.clone())
        {
            bind_with_spelled(args, "--ro-bind", &canon);
        }
    }
}

/// The targets of existing instruction entries that are symbolic links:
/// candidates for a read-only bind when they resolve inside the work tree
/// or an admin folder (checked again by the mounts).
#[cfg(target_os = "linux")]
fn wall1_symlink_targets(admins: &[AdminTarget]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for admin in admins {
        for &name in WALL1_RO_ENTRIES {
            let sub = admin.path.join(name);
            if sub.symlink_metadata().is_ok_and(|m| m.is_symlink())
                && let Ok(target) = std::fs::read_link(&sub)
            {
                let abs = if target.is_absolute() {
                    target
                } else {
                    admin.path.join(target)
                };
                out.push(abs);
            }
        }
    }
    out
}

#[cfg(target_os = "linux")]
impl Workspace {
    fn of(
        cwd: &Path,
        args: &[OsString],
        env: &BTreeMap<String, String>,
        known: Option<&KnownGitFolder>,
        project_case: bool,
        repair: Option<&str>,
    ) -> io::Result<Option<Self>> {
        let start = if cwd.as_os_str().is_empty() {
            std::env::current_dir()?
        } else if cwd.is_absolute() {
            cwd.to_path_buf()
        } else {
            std::env::current_dir()?.join(cwd)
        };
        let mut effective = start.clone();
        let mut named = Vec::new();
        let mut rest = args.iter();
        while let Some(arg) = rest.next() {
            let text = arg.to_string_lossy();
            match text.as_ref() {
                "-C" => {
                    if let Some(next) = rest.next() {
                        effective = effective.join(next);
                    }
                }
                "-c" => {
                    rest.next();
                }
                "--git-dir" | "--work-tree" => named.extend(rest.next().map(PathBuf::from)),
                _ => {
                    if let Some(value) = text
                        .strip_prefix("--git-dir=")
                        .or_else(|| text.strip_prefix("--work-tree="))
                    {
                        named.push(PathBuf::from(value));
                    } else if !text.starts_with('-') {
                        break;
                    }
                }
            }
        }
        named.extend(
            ["GIT_DIR", "GIT_WORK_TREE"]
                .iter()
                .filter_map(|key| env.get(*key))
                .map(PathBuf::from),
        );
        let candidates = std::iter::once(effective.clone())
            .chain(named.into_iter().map(|path| effective.join(path)));
        for mut candidate in candidates {
            // A repository is judged by the folder that holds its `.git`.
            if candidate.file_name().is_some_and(|name| name == ".git") {
                candidate.pop();
            }
            let spelled = lexical(&candidate);
            let real = std::fs::canonicalize(&candidate).ok();
            let inside_real = real.as_deref().and_then(data_folder_above).is_some();
            if !inside_real && data_folder_above(&spelled).is_none() {
                // Outside a data folder: every repository is confined, from
                // the first command on. With no repository there is nothing
                // to confine, and the command runs directly.
                let ceiling = ceiling_below(env);
                if let Some(root) = real
                    .as_deref()
                    .and_then(|real| repository_root(real, &ceiling))
                {
                    // A `.git` file the known folder does not vouch for refuses the command
                    // here, before anything is made or bound; otherwise the known folder is
                    // kept only for the verified seat, with its admin folder.
                    let seat = seat_common_dir(&root, known, project_case, repair)?;
                    let known = seat.as_ref().and(known.cloned());
                    return Ok(Some(Self {
                        spelled: None,
                        known,
                        seat_admin: seat,
                        root,
                        data: PathBuf::new(),
                        cwd: start,
                    }));
                }
                continue;
            }
            // A link that leads out of the data folder must not pick what is shown.
            let real = real.filter(|_| inside_real).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "git workspace is not a folder inside its data folder / \
                     git 工作區不是資料夾內的目錄",
                )
            })?;
            let data = data_folder_above(&real)
                .map(Path::to_path_buf)
                .unwrap_or_default();
            let root = real
                .ancestors()
                .take_while(|dir| data_folder_above(dir) == Some(data.as_path()))
                .filter(|dir| dir.join(".git").symlink_metadata().is_ok())
                .last()
                .unwrap_or(&real)
                .to_path_buf();
            let depth = real
                .strip_prefix(&root)
                .map_or(0, |rel| rel.components().count());
            let spelled_root = spelled.ancestors().nth(depth).map(Path::to_path_buf);
            let seat = seat_common_dir(&root, known, project_case, repair)?;
            let known = seat.as_ref().and(known.cloned());
            return Ok(Some(Self {
                spelled: spelled_root.filter(|path| *path != root),
                known,
                seat_admin: seat,
                root,
                data,
                cwd: start,
            }));
        }
        Ok(None)
    }

    /// An existing path named by an argument that git must be able to read.
    fn readable(&self, value: &str) -> Option<PathBuf> {
        let path = PathBuf::from(value);
        // The sandbox has its own devices; a setting such as
        // `core.hooksPath=/dev/null` must not put a read-only one over them.
        if !path.is_absolute() || path.starts_with("/dev") || !path.exists() {
            return None;
        }
        let real = std::fs::canonicalize(&path).ok()?;
        // Never a folder that holds the workspace or the data folder.
        (!self.root.starts_with(&real)
            && !self.data.starts_with(&real)
            && !real.starts_with(&self.root))
        .then(|| lexical(&path))
    }

    /// The caller-provided git pointers as (writable, path) pairs, for
    /// the sandbox binds: the repository redirects (`GIT_DIR`,
    /// `GIT_WORK_TREE`, `GIT_COMMON_DIR`), the index file, and the
    /// object stores. Only usable ones are named; a missing path, a
    /// link in its place, or the wrong kind is silently skipped, never
    /// bound and never an error. Git's own semantics for such values
    /// then apply (a missing index reads as empty), which pass-through
    /// callers rely on; a caller that needs a pointer checks it itself
    /// before asking.
    fn usable_git_pointers(&self, env: &BTreeMap<String, String>) -> Vec<(bool, PathBuf)> {
        let mut out = Vec::new();
        for (name, directory, writable) in [
            ("GIT_DIR", true, true),
            ("GIT_WORK_TREE", true, true),
            ("GIT_COMMON_DIR", true, true),
            ("GIT_INDEX_FILE", false, true),
            ("GIT_OBJECT_DIRECTORY", true, false),
        ] {
            if let Some(value) = env.get(name)
                && let Ok(path) = self.git_pointer(value, directory)
            {
                out.push((writable, path));
            }
        }
        if let Some(alternates) = env.get("GIT_ALTERNATE_OBJECT_DIRECTORIES") {
            for dir in alternates.split(':') {
                if dir.is_empty() {
                    continue;
                }
                if let Ok(path) = self.git_pointer(dir, true) {
                    out.push((false, path));
                }
            }
        }
        out
    }

    /// A caller-provided git pointer (`GIT_INDEX_FILE`, object stores):
    /// absolute, present, the expected kind (git writes the index file),
    /// and no link in its place or its parent's. Anything else refuses
    /// the command, since git would read a missing path as empty and
    /// succeed with wrong results.
    fn git_pointer(&self, value: &str, directory: bool) -> io::Result<PathBuf> {
        let path = PathBuf::from(value);
        let usable = path.is_absolute()
            && path
                .symlink_metadata()
                .is_ok_and(|meta| !meta.is_symlink() && meta.is_dir() == directory)
            && path
                .parent()
                .is_some_and(|parent| parent.symlink_metadata().is_ok_and(|meta| meta.is_dir()));
        usable.then(|| lexical(&path)).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("git pointer is not usable: {value}"),
            )
        })
    }

    /// The folder is one wefton is filling, and nothing else the command names could hold
    /// an agent's writing. Each word is judged whole and, for `key=value`
    /// settings, its value too: an absolute word in a data folder outside
    /// this one refuses the neutral way, whatever the spelling (`=` in
    /// the path hides nothing). Calls that read another repository as a
    /// remote never reach this question with a sandbox: the caller
    /// confines those by their subcommand alone.
    fn only_wefton_wrote(&self, args: &[OsString]) -> bool {
        if self.known.is_some()
            || !FILLING
                .lock()
                .is_ok_and(|folders| folders.contains(&self.root))
        {
            return false;
        }
        args.iter().all(|arg| {
            let word = arg.to_string_lossy();
            [word.as_ref(), word.rsplit('=').next().unwrap_or(&word)]
                .iter()
                .all(|text| {
                    let path = Path::new(text);
                    !path.is_absolute()
                        || !in_data_folder(path)
                        || path
                            .canonicalize()
                            .is_ok_and(|real| real.starts_with(&self.root))
                })
        })
    }

    /// All git admin folders in reach (primary, existing worktrees,
    /// existing modules/**, and writable GIT_DIR / GIT_COMMON_DIR
    /// pointers), shallowest first. A breached discovery bound refuses the
    /// confined command by name instead of protecting half.
    fn discover_admins(
        &self,
        env: &std::collections::BTreeMap<String, String>,
        subcommand_name: &str,
    ) -> io::Result<Vec<AdminTarget>> {
        let mut admin_map: std::collections::BTreeMap<PathBuf, AdminKind> =
            std::collections::BTreeMap::new();
        if let Some(known) = &self.known {
            add_admin_with_children(
                &known.common,
                AdminKind::Primary,
                &mut admin_map,
                &self.root,
                subcommand_name,
            )?;
        }
        if let Some(admin) = &self.seat_admin {
            add_admin_with_children(
                admin,
                AdminKind::WorktreeAdmin,
                &mut admin_map,
                &self.root,
                subcommand_name,
            )?;
        }
        let dotgit = self.root.join(".git");
        if dotgit.symlink_metadata().is_ok_and(|meta| meta.is_dir()) {
            add_admin_with_children(
                &dotgit,
                AdminKind::Primary,
                &mut admin_map,
                &self.root,
                subcommand_name,
            )?;
        } else if is_bare_root(&self.root) {
            add_admin_with_children(
                &self.root,
                AdminKind::Primary,
                &mut admin_map,
                &self.root,
                subcommand_name,
            )?;
        }
        for name in ["GIT_DIR", "GIT_COMMON_DIR"] {
            if let Some(value) = env.get(name)
                && let Ok(path) = self.git_pointer(value, true)
            {
                add_admin_with_children(
                    &path,
                    AdminKind::Primary,
                    &mut admin_map,
                    &self.root,
                    subcommand_name,
                )?;
            }
        }
        let mut admins: Vec<AdminTarget> = admin_map
            .into_iter()
            .map(|(path, kind)| AdminTarget { path, kind })
            .collect();
        admins.sort_by(|a, b| {
            a.path
                .components()
                .count()
                .cmp(&b.path.components().count())
                .then_with(|| a.path.cmp(&b.path))
        });
        Ok(admins)
    }

    fn confine(
        &self,
        git_args: Vec<OsString>,
        env: &BTreeMap<String, String>,
    ) -> io::Result<HostGit> {
        let filter = crate::sealed_filter::SealedFilter::create().map_err(|error| {
            io::Error::new(
                error.kind(),
                "no system-call filter for this computer / 這台電腦沒有系統呼叫過濾器",
            )
        })?;
        // Confined git keeps the host root: it unshares everything but
        // mounts no new root. The filter rides along from memory.
        let mut args: Vec<OsString> = ["--seccomp".to_owned(), filter.fd_number()]
            .into_iter()
            .map(OsString::from)
            .chain(
                [
                    "--new-session",
                    "--unshare-all",
                    "--cap-drop",
                    "ALL",
                    "--ro-bind",
                    "/usr",
                    "/usr",
                ]
                .map(OsString::from),
            )
            .collect();
        args.push("--die-with-parent".into());
        for dir in [
            "/bin",
            "/lib",
            "/lib64",
            "/etc/alternatives",
            "/etc/ld.so.cache",
        ] {
            args.extend(["--ro-bind-try", dir, dir].map(OsString::from));
        }
        args.extend(["--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp"].map(OsString::from));
        // The seat's known git folder, verified against the work tree's `.git` when the
        // workspace was found: objects and refs are shared with the repository; its
        // instructions are locked down by Wall 1 + Wall 2 after all writable binds.
        if let Some(known) = &self.known {
            let path = &known.common;
            args.extend(["--bind".into(), path.into(), path.into()]);
        }
        // The seat's own admin folder below it, kept only after its back link named this
        // seat back and its `commondir` matched the known folder: git reads the seat's
        // index and refs there and writes its locks there, so it stays writable. Nothing
        // else a repository file names is ever bound.
        if let Some(admin) = &self.seat_admin {
            args.extend(["--bind".into(), admin.into(), admin.into()]);
        }
        if let Some(target) = creation_target(&git_args, &self.cwd, &self.root) {
            // The command creates this folder outside the workspace: make
            // it on the host and bind it in, or the creation lands in the
            // sandbox's scratch and is silently lost. Whole parents, as
            // git makes them (`worktree add`, `clone` and `init` all make
            // missing parents); what cannot be made is refused with its
            // name, never silently lost. The bind also covers the spelled
            // path, whose parents may be links the sandbox does not see.
            let refused = |error: std::io::Error| {
                io::Error::new(
                    error.kind(),
                    format!(
                        "cannot create the git target folder {}: {error} / \
                         無法建立 git 目標目錄{}：{error}",
                        target.display(),
                        target.display()
                    ),
                )
            };
            std::fs::create_dir_all(&target).map_err(refused)?;
            let real = std::fs::canonicalize(&target).map_err(refused)?;
            if !real.symlink_metadata().is_ok_and(|meta| meta.is_dir()) {
                return Err(refused(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!(
                        "the git target {} is not a folder / git 目標{}不是目錄",
                        target.display(),
                        target.display()
                    ),
                )));
            }
            let spelled = lexical(&target);
            let same = spelled == real;
            args.extend(["--bind".into(), real.clone().into(), real.clone().into()]);
            if !same {
                args.extend(["--bind".into(), real.into(), spelled.into_os_string()]);
            }
        }
        // A review reads a worker's objects from its own repository through
        // alternates: what git is told to read must be visible inside, read
        // only. The same checks as for paths in arguments apply.
        if let Some(alternates) = env.get("GIT_ALTERNATE_OBJECT_DIRECTORIES") {
            for dir in alternates.split(':') {
                if let Some(path) = self.readable(dir) {
                    args.extend(["--ro-bind".into(), path.clone().into(), path.into()]);
                }
            }
        }
        for arg in &git_args {
            let text = arg.to_string_lossy();
            let value = text
                .split_once('=')
                .map_or(text.as_ref(), |(_, value)| value);
            // The word whole first: a source path that holds `=` is a
            // path, not a setting, and the sandbox must see it too. The
            // `key=value` value stays for `-c` settings.
            if let Some(path) = self
                .readable(text.as_ref())
                .or_else(|| self.readable(value))
            {
                // An empty folder is where git was asked to create something.
                // A link in its place is refused; what a concurrent writer
                // swaps in after this check is as it is for any two
                // processes mounting the same path.
                let empty = path.symlink_metadata().is_ok_and(|meta| meta.is_dir())
                    && path.parent().is_none_or(|parent| {
                        parent.symlink_metadata().is_ok_and(|meta| meta.is_dir())
                    })
                    && std::fs::read_dir(&path).is_ok_and(|mut entries| entries.next().is_none());
                let bind = if empty { "--bind" } else { "--ro-bind" };
                args.extend([bind.into(), path.clone().into(), path.clone().into()]);
                // A source that names its git folder outside itself (a linked
                // worktree, a submodule, a linked `.git`): confined git reads
                // the same folders host git would, read-only, under the same
                // checks as any bound path.
                for extra in source_git_dirs(&path) {
                    if let Some(bound) = self.readable(&extra.to_string_lossy()) {
                        args.extend(["--ro-bind".into(), bound.clone().into(), bound.into()]);
                    }
                }
            }
        }
        // Caller-provided git pointers outside the workspace: the code index's
        // kept index copy (read and refreshed), and the review import's
        // quarantine object stores (read). Bound in as spelled.
        for (writable, path) in self.usable_git_pointers(env) {
            let bind = if writable { "--bind" } else { "--ro-bind" };
            args.extend([bind.into(), path.clone().into(), path.into()]);
        }
        // The caller's own git: a wrapper runs confined, with the
        // same bounds as the git it stands in for. The sandbox gets
        // nothing writable but the workspace and its own scratch, so
        // only the file itself (spelled and real path) and its prefix
        // libraries are bound, read-only; the folder that holds it is
        // never bound. Under the workspace or the system folders it is
        // covered already; unresolvable, the word stays `git`, as
        // before; unstartable inside, the system git answers, or the
        // command is refused naming the file.
        let (resolved, git_binds) = resolve_caller_git(env, &self.root, Path::new(SYSTEM_GIT))?;
        for bind in &git_binds {
            args.extend([
                "--ro-bind".into(),
                bind.as_os_str().to_owned(),
                bind.as_os_str().to_owned(),
            ]);
        }
        for dest in std::iter::once(&self.root).chain(&self.spelled) {
            args.extend([
                "--bind".into(),
                self.root.clone().into_os_string(),
                dest.clone().into_os_string(),
            ]);
        }
        // Collect all git admin folders in reach (primary, existing worktrees,
        // existing modules/**, and writable GIT_DIR / GIT_COMMON_DIR pointers),
        // read config names from every scope (no program started), neutralize
        // every non-allow-listed driver via GIT_CONFIG_COUNT, and mount
        // existing Wall 1 instruction entries read-only (never creating any
        // absent entry in a person's `.git`).
        let display_args = crate::git_drivers::user_display_args(&git_args);
        let subcommand = subcommand_kind(&git_args);
        let subcommand_name = git_args
            .get(command_at(&git_args))
            .map(|word| word.to_string_lossy().into_owned())
            .unwrap_or_else(|| "git".to_owned());
        let admins = self.discover_admins(env, &subcommand_name)?;
        let admin_paths: Vec<PathBuf> = admins.iter().map(|admin| admin.path.clone()).collect();
        let merged =
            crate::git_drivers::collect_merged_config(&admin_paths, env).map_err(|error| {
                discovery_refusal(
                    &self.root,
                    &subcommand_name,
                    &format!("cannot verify git settings: {error}")
                        .chars()
                        .take(200)
                        .collect::<String>(),
                )
            })?;
        let neutralization = crate::git_drivers::build_neutralization(
            &self.root,
            &self.data,
            &admin_paths,
            &merged,
            env,
        );
        for bind in &neutralization.extra_ro_binds {
            args.extend([
                "--ro-bind".into(),
                bind.as_os_str().to_owned(),
                bind.as_os_str().to_owned(),
            ]);
        }
        if !admins.is_empty() {
            let symlink_targets = wall1_symlink_targets(&admins);
            let instructions = crate::git_drivers::worktree_instruction_paths(
                &self.root,
                &admin_paths,
                &merged,
                env,
            );
            emit_wall1_mounts(
                &mut args,
                &self.root,
                self.spelled.as_deref(),
                &admins,
                subcommand,
                &symlink_targets,
                &instructions,
            );
        }
        // The start folder exists inside only when it is on the way to, or in, the workspace.
        let chdir = if self.cwd.starts_with(&self.root)
            || self
                .spelled
                .as_ref()
                .is_some_and(|path| self.cwd.starts_with(path))
            || self.root.starts_with(&self.cwd)
        {
            self.cwd.clone()
        } else {
            PathBuf::from("/")
        };
        args.extend(["--chdir".into(), chdir.into_os_string()]);
        // A repository include.path that names a file outside the workspace is not bound: git
        // runs without it, silently skipping the unreadable include as it does for any missing one.
        let mut kept = kept_env(env);
        crate::git_drivers::apply_config_overrides(&mut kept, &neutralization.overrides);
        args.push("--clearenv".into());
        for (key, value) in &kept {
            args.extend(["--setenv".into(), key.into(), value.into()]);
        }
        // Wefton's own mark: confined git runs programs the repository
        // names, so a person inside is refused like in a turn.
        args.extend(wefton_contracts::sandbox_role::sandbox_mark_argv().map(OsString::from));
        args.extend(["--", "/usr/bin/prlimit"].map(OsString::from));
        // Reading out or packing a whole project takes processor time with its size.
        let whole = git_args.get(command_at(&git_args)).is_some_and(|command| {
            [
                "cat-file",
                "diff",
                "diff-tree",
                "ls-tree",
                "pack-objects",
                "index-pack",
                "hash-object",
                "read-tree",
                "write-tree",
                "commit-tree",
                "update-index",
            ]
            .iter()
            .any(|name| command == name)
        });
        args.extend(LIMITS.map(|limit| match limit {
            "--cpu=120" if whole => OsString::from("--cpu=7200"),
            limit => OsString::from(limit),
        }));
        let word: OsString = resolved
            .as_deref()
            .map(|spelled| spelled.as_os_str().to_owned())
            .unwrap_or_else(|| "git".into());
        args.extend(["--".into(), word]);
        for setting in SIZE_SETTINGS {
            args.extend(["-c".into(), setting.into()]);
        }
        let hardened = harden_diff_and_pager_args(git_args, !neutralization.has_allowed_textconv);
        args.extend(hardened);
        let program = ["/usr/bin/bwrap", "/usr/local/bin/bwrap"]
            .into_iter()
            .find(|path| Path::new(path).is_file())
            .unwrap_or("bwrap");
        Ok(HostGit {
            program: program.into(),
            args,
            env: kept,
            confined: true,
            filter: Some(std::sync::Arc::new(filter)),
            neutralized_filters: neutralization.neutralized_filters,
            neutralized_merge_drivers: neutralization.neutralized_merge_drivers,
            display_args,
        })
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use wefton_foundation::git_repo::GitRepo;

    fn folder(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("wefton-hostgit-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.canonicalize().unwrap()
    }

    /// The door covers the exe-relative scratch (`tempfile::tempdir_in`
    /// of the binary's own folder, below `<target>/<profile>/deps`) as
    /// well as the system temp folder, and the ref writer shares that
    /// scope; anywhere else stays shut.
    #[test]
    fn door_roots_cover_exe_scratch_for_git_and_writer() {
        let exe = std::env::current_exe().unwrap();
        let deps = exe.parent().unwrap();
        assert_eq!(deps.file_name().unwrap(), "deps");
        let probe = deps.join(format!("hostgitb-door-probe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&probe);
        std::fs::create_dir_all(&probe).unwrap();
        assert!(below_test_temp(&probe), "exe scratch must be doored");
        assert!(
            ref_writer_may_run_direct(&probe),
            "writer shares the door scope"
        );
        std::fs::remove_dir_all(&probe).unwrap();
        let outside = Path::new(env!("CARGO_MANIFEST_DIR"));
        assert!(!below_test_temp(outside), "sources stay shut");
        assert!(
            !ref_writer_may_run_direct(outside),
            "writer stays shut outside"
        );
    }

    /// Whether this machine can sandbox: tests pin confinement where it
    /// can, the neutered direct fallback where it cannot. Loud when the
    /// sandbox host requires the real thing.
    fn sandboxed() -> bool {
        let usable = bubblewrap_usable();
        assert!(
            usable || std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_none(),
            "bwrap required but unusable on this machine"
        );
        usable
    }

    /// The direct fallback carries the neutering words, not binds.
    fn assert_neutered_direct(prepared: &HostGit) {
        assert!(!prepared.confined);
        assert_eq!(prepared.program, "git");
        let words: Vec<String> = prepared
            .args
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert!(
            words.contains(&"core.hooksPath=/dev/null".to_string()),
            "{words:?}"
        );
        assert!(
            !words
                .iter()
                .any(|word| word == "--bind" || word == "--ro-bind"),
            "{words:?}"
        );
    }

    #[test]
    fn every_repository_is_confined_from_the_first_command() {
        let usable = sandboxed();
        let data = folder("data");
        let outside = folder("outside");
        std::fs::write(data.join(DATA_STORE_FILE), b"").unwrap();
        let copy = data.join("worktrees/p/w");
        std::fs::create_dir_all(copy.join(".git")).unwrap();
        let env = BTreeMap::from([("SECRET_TOKEN".to_string(), "x".to_string())]);
        // A repository of a person who never had an agent: confined too.
        let clean = outside.join("clean");
        std::fs::create_dir_all(clean.join(".git")).unwrap();
        for prepared in [
            host_git(&clean, ["status"], &env, &GitRepo::wefton_made()).unwrap(),
            host_git(&copy, ["status"], &env, &GitRepo::wefton_made()).unwrap(),
            host_git(
                &outside,
                ["-C", copy.to_str().unwrap(), "status"],
                &env,
                &GitRepo::wefton_made(),
            )
            .unwrap(),
            host_git(
                &outside,
                [format!("--git-dir={}", copy.join(".git").display())],
                &env,
                &GitRepo::wefton_made(),
            )
            .unwrap(),
        ] {
            assert_eq!(prepared.confined, usable);
            if usable {
                assert!(!prepared.env.contains_key("SECRET_TOKEN"));
                assert!(prepared.args.iter().any(|arg| arg == "--unshare-all"));
            } else {
                assert_neutered_direct(&prepared);
            }
        }
        // A repository directly in the data folder is confined like any other.
        let direct = data.join("repo");
        std::fs::create_dir_all(direct.join(".git")).unwrap();
        let named = BTreeMap::from([("GIT_DIR".to_string(), ".git".to_string())]);
        assert_eq!(
            host_git(&direct, ["status"], &named, &GitRepo::wefton_made())
                .unwrap()
                .confined,
            usable
        );
        // Only a folder found empty, while wefton fills it, goes the direct way.
        let fresh = data.join("worktrees/p/fresh");
        std::fs::create_dir_all(&fresh).unwrap();
        assert_eq!(
            host_git(&fresh, ["init"], &env, &GitRepo::wefton_made())
                .unwrap()
                .confined,
            usable
        );
        assert!(filling(&copy).is_err());
        let guard = filling(&fresh).unwrap();
        let direct = host_git(&fresh, ["init"], &env, &GitRepo::wefton_made()).unwrap();
        assert!(!direct.confined);
        assert!(!direct.env.contains_key("SECRET_TOKEN"));
        assert_eq!(direct.env["GIT_CONFIG_GLOBAL"], "/dev/null");
        assert!(
            direct
                .args
                .iter()
                .any(|arg| arg == "core.hooksPath=/dev/null")
        );
        // Another workspace named by the same command keeps it confined.
        let other = format!("--git-dir={}", copy.join(".git").display());
        assert_eq!(
            host_git(
                &fresh,
                [other.as_str(), "log"],
                &env,
                &GitRepo::wefton_made()
            )
            .unwrap()
            .confined,
            usable
        );
        assert_eq!(
            host_git(&copy, ["status"], &env, &GitRepo::wefton_made())
                .unwrap()
                .confined,
            usable
        );
        drop(guard);
        assert_eq!(
            host_git(&fresh, ["status"], &env, &GitRepo::wefton_made())
                .unwrap()
                .confined,
            usable
        );
        // A link out of the data folder is refused.
        std::os::unix::fs::symlink(&outside, data.join("worktrees/p/link")).unwrap();
        assert!(
            host_git(
                &data.join("worktrees/p/link"),
                ["status"],
                &env,
                &GitRepo::wefton_made()
            )
            .is_err()
        );
        std::fs::remove_dir_all(data).unwrap();
        std::fs::remove_dir_all(outside).unwrap();
    }

    #[test]
    fn commands_without_a_repository_run_directly() {
        let outside = folder("norepo");
        let env = BTreeMap::from([("HOME".to_string(), "/h".to_string())]);
        // An empty folder, and the root itself: no repository, no sandbox,
        // and in particular no `--bind / /`.
        for cwd in [outside.as_path(), Path::new("/")] {
            let direct = host_git(cwd, ["status"], &env, &GitRepo::wefton_made()).unwrap();
            assert!(!direct.confined, "{}", cwd.display());
            assert_eq!(direct.env, env);
            assert!(
                !direct.args.iter().any(|arg| arg == "--bind / /")
                    && !direct
                        .args
                        .windows(2)
                        .any(|pair| pair[0] == "--bind" && pair[1] == "/"),
                "{}",
                cwd.display()
            );
        }
        std::fs::remove_dir_all(outside).unwrap();
    }

    #[test]
    fn global_and_system_setting_reads_run_directly() {
        let usable = sandboxed();
        let outside = folder("cfgread");
        let repo = outside.join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let env = BTreeMap::from([("HOME".to_string(), "/h".to_string())]);
        // Even inside a repository: a global or system read touches no
        // repository content, so the person's settings stay readable.
        for args in [
            vec!["config", "--global", "--get", "user.name"],
            vec!["config", "--system", "--get", "user.name"],
            vec![
                "-C",
                repo.to_str().unwrap(),
                "config",
                "--global",
                "user.name",
            ],
        ] {
            let direct = host_git(&repo, args, &env, &GitRepo::wefton_made()).unwrap();
            assert!(!direct.confined);
            assert_eq!(direct.env["HOME"], "/h");
        }
        // A repository scope stays confined.
        for args in [
            vec!["config", "--get", "user.name"],
            vec!["config", "--global", "--local", "--get", "user.name"],
            vec!["config", "--file", ".git/config", "--get", "user.name"],
        ] {
            assert_eq!(
                host_git(&repo, args, &env, &GitRepo::wefton_made())
                    .unwrap()
                    .confined,
                usable
            );
        }
        std::fs::remove_dir_all(outside).unwrap();
    }

    /// A linked worktree, built by hand: the worktree's `.git` file names the admin
    /// folder, which links back and names the common folder. Returns the project, the common
    /// folder, and the worktree.
    fn seat_fixture(outside: &Path) -> (PathBuf, PathBuf, PathBuf) {
        let main = outside.join("main");
        let common = main.join(".git");
        let admin = common.join("worktrees/wt");
        let wt = outside.join("wt");
        std::fs::create_dir_all(&admin).unwrap();
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(wt.join(".git"), format!("gitdir: {}\n", admin.display())).unwrap();
        std::fs::write(
            admin.join("gitdir"),
            format!("{}\n", wt.join(".git").display()),
        )
        .unwrap();
        std::fs::write(admin.join("commondir"), "../..\n").unwrap();
        (main, common, wt)
    }

    /// The verified folder a project row would hold for `common`: canonical with
    /// its device and inode, as the person's open stored it.
    fn verified(common: &Path) -> wefton_foundation::git_repo::VerifiedGitFolder {
        use wefton_foundation::git_repo::VerifiedGitFolder;
        let common = common.canonicalize().unwrap();
        let (dev, ino) = VerifiedGitFolder::file_id(&common).unwrap();
        VerifiedGitFolder::new(common, dev, ino)
    }

    /// Whether `prepared` binds `path` with `flag` (`--bind` or `--ro-bind`).
    fn has_bind(prepared: &HostGit, flag: &str, path: &Path) -> bool {
        let words: Vec<String> = prepared
            .args
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        let path = path.to_string_lossy().into_owned();
        words
            .windows(3)
            .any(|pair| pair[0] == flag && pair[1] == path && pair[2] == path)
    }

    #[test]
    fn seat_worktree_confines_with_the_known_git_folder() {
        let usable = sandboxed();
        let outside = folder("seat");
        let (_main, common, wt) = seat_fixture(&outside);
        let env = BTreeMap::new();
        // Without the project's known folder the `.git` file refuses the command, naming
        // the folder it names; nothing it names is bound.
        let refusal = host_git(&wt, ["status"], &env, &GitRepo::wefton_made()).unwrap_err();
        let refusal = refusal.to_string();
        assert!(
            refusal.contains("stands outside the sandbox")
                && refusal.contains("open the repository that holds it"),
            "{refusal}"
        );
        assert!(
            refusal.contains("worktrees/wt"),
            "the sentence names the folder: {refusal}"
        );
        // With it the seat confines, and the known folder is bound in: read-write for
        // objects and refs, with its settings covered by read-only mounts.
        let repo = GitRepo::seat_record(&wt, &verified(&common));
        let prepared = host_git(&wt, ["status"], &env, &repo).unwrap();
        assert_eq!(prepared.confined, usable);
        if !usable {
            assert_neutered_direct(&prepared);
            std::fs::remove_dir_all(outside).unwrap();
            return;
        }
        assert!(has_bind(&prepared, "--bind", &common), "the known folder");
        for name in ["config", "config.worktree", "hooks", "info"] {
            let sub = common.join(name);
            if sub.exists() {
                assert!(has_bind(&prepared, "--ro-bind", &sub), "{name}");
            }
        }
        // The verified seat admin below it is bound writable: git reads the seat's index
        // there and writes its locks there.
        let admin = common.join("worktrees/wt");
        assert!(has_bind(&prepared, "--bind", &admin), "the seat admin");
        std::fs::remove_dir_all(outside).unwrap();
    }

    #[test]
    fn git_pointers_outside_the_workspace_are_bound_in() {
        let usable = sandboxed();
        let outside = folder("gitptr");
        let repo = outside.join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let index = outside.join("copy.index");
        std::fs::write(&index, "index").unwrap();
        let objects = outside.join("objects");
        std::fs::create_dir(&objects).unwrap();
        let alt = outside.join("alt");
        std::fs::create_dir(&alt).unwrap();
        // A second repository the caller redirects to.
        let other = outside.join("other");
        std::fs::create_dir_all(other.join(".git")).unwrap();
        let env = BTreeMap::from([
            (
                "GIT_INDEX_FILE".to_string(),
                index.to_string_lossy().into_owned(),
            ),
            (
                "GIT_OBJECT_DIRECTORY".to_string(),
                objects.to_string_lossy().into_owned(),
            ),
            (
                "GIT_ALTERNATE_OBJECT_DIRECTORIES".to_string(),
                alt.to_string_lossy().into_owned(),
            ),
            (
                "GIT_DIR".to_string(),
                other.join(".git").to_string_lossy().into_owned(),
            ),
            (
                "GIT_WORK_TREE".to_string(),
                other.to_string_lossy().into_owned(),
            ),
        ]);
        let prepared = host_git(&repo, ["status"], &env, &GitRepo::wefton_made()).unwrap();
        assert_eq!(prepared.confined, usable);
        // Without a sandbox there is nothing to bind: direct git sees
        // the whole machine, so the pointers need no binds at all.
        if !usable {
            assert_neutered_direct(&prepared);
        }
        let words: Vec<String> = prepared
            .args
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        // The index copy is refreshed in place; the object stores are read.
        // (Direct git needs no binds: it already sees the whole machine.)
        if usable {
            for (flag, path) in [
                ("--bind", index.to_string_lossy().into_owned()),
                ("--ro-bind", objects.to_string_lossy().into_owned()),
                ("--ro-bind", alt.to_string_lossy().into_owned()),
                ("--bind", other.join(".git").to_string_lossy().into_owned()),
                ("--bind", other.to_string_lossy().into_owned()),
            ] {
                assert!(
                    words
                        .windows(3)
                        .any(|pair| pair[0] == flag && pair[1] == path && pair[2] == path),
                    "{flag} {path}: {words:?}"
                );
            }
        }
        // An unusable pointer is silently skipped, never bound and never
        // an error: git's own semantics apply, which pass-through
        // callers rely on. A missing path, a link in its place, and the
        // wrong kind (git writes the index file, and reads object stores
        // as folders) all prepare fine, with no bind naming them.
        let link = outside.join("link.index");
        std::os::unix::fs::symlink(&index, &link).unwrap();
        for (name, value) in [
            (
                "GIT_INDEX_FILE",
                outside.join("gone.index").to_string_lossy().into_owned(),
            ),
            ("GIT_INDEX_FILE", link.to_string_lossy().into_owned()),
            ("GIT_INDEX_FILE", objects.to_string_lossy().into_owned()),
            ("GIT_OBJECT_DIRECTORY", index.to_string_lossy().into_owned()),
        ] {
            let env = BTreeMap::from([(name.to_string(), value.clone())]);
            let prepared = host_git(&repo, ["status"], &env, &GitRepo::wefton_made()).unwrap();
            assert_eq!(prepared.confined, usable);
            let words: Vec<String> = prepared
                .args
                .iter()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect();
            // No bind triple names it (the value itself still reaches
            // git through the environment, as git's own semantics say).
            assert!(
                !words
                    .windows(3)
                    .any(|pair| (pair[0] == "--bind" || pair[0] == "--ro-bind")
                        && pair[1] == value
                        && pair[2] == value),
                "{name} {value}: {words:?}"
            );
        }
        std::fs::remove_dir_all(outside).unwrap();
    }

    #[test]
    fn bare_repository_is_confined_and_a_link_is_never_bound_writable() {
        let usable = sandboxed();
        let outside = folder("barelink");
        let bare = outside.join("bare.git");
        std::fs::create_dir_all(bare.join("objects")).unwrap();
        std::fs::create_dir_all(bare.join("refs")).unwrap();
        std::fs::write(bare.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        let env = BTreeMap::new();
        assert_eq!(
            host_git(&bare, ["status"], &env, &GitRepo::wefton_made())
                .unwrap()
                .confined,
            usable
        );
        // A link where git was asked to create something is mounted
        // read-only, never writable.
        let repo = outside.join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let target = outside.join("target");
        std::fs::create_dir(&target).unwrap();
        let link = outside.join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let prepared = host_git(
            &repo,
            [
                "clone",
                "--",
                repo.to_str().unwrap(),
                link.to_str().unwrap(),
            ],
            &env,
            &GitRepo::wefton_made(),
        )
        .unwrap();
        assert_eq!(prepared.confined, usable);
        if !usable {
            assert_neutered_direct(&prepared);
            std::fs::remove_dir_all(outside).unwrap();
            return;
        }
        let words: Vec<String> = prepared
            .args
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        let link = link.to_string_lossy().into_owned();
        assert!(
            words
                .windows(3)
                .any(|pair| pair[0] == "--ro-bind" && pair[1] == link && pair[2] == link),
            "{words:?}"
        );
        assert!(
            !words
                .windows(2)
                .any(|pair| pair[0] == "--bind" && pair[1] == link),
            "{words:?}"
        );
        std::fs::remove_dir_all(outside).unwrap();
    }

    #[test]
    fn creation_outside_the_workspace_is_made_and_bound() {
        fn bound(prepared: &HostGit, flag: &str, path: &Path) -> bool {
            prepared.args.windows(3).any(|pair| {
                pair[0] == flag && pair[1] == path.as_os_str() && pair[2] == path.as_os_str()
            })
        }
        let usable = sandboxed();
        let outside = folder("outside-create");
        let repo = outside.join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let env = BTreeMap::new();
        // `worktree add` into a sibling: made on the host, bound in.
        // The bundled `-qb` is the form the maintenance fixtures use.
        let sibling = outside.join("wt-new");
        let prepared = host_git(
            &repo,
            ["worktree", "add", "-qb", "x", sibling.to_str().unwrap()],
            &env,
            &GitRepo::wefton_made(),
        )
        .unwrap();
        assert_eq!(prepared.confined, usable);
        if usable {
            assert!(sibling.is_dir(), "the target is made on the host");
            assert!(bound(&prepared, "--bind", &sibling), "{:?}", prepared.args);
        } else {
            assert!(!sibling.exists(), "no sandbox, no pre-creation");
        }
        // An attached bundle value takes nothing after it.
        let sibling2 = outside.join("wt-attached");
        host_git(
            &repo,
            ["worktree", "add", "-qbx", sibling2.to_str().unwrap()],
            &env,
            &GitRepo::wefton_made(),
        )
        .unwrap();
        if usable {
            assert!(sibling2.is_dir());
        }
        // A long flag ending in a short value letter takes nothing.
        let sibling3 = outside.join("wt-long");
        let src3 = outside.join("src3");
        std::fs::create_dir_all(src3.join(".git")).unwrap();
        host_git(
            &repo,
            [
                "clone",
                "--filter=b",
                src3.to_str().unwrap(),
                sibling3.to_str().unwrap(),
            ],
            &env,
            &GitRepo::wefton_made(),
        )
        .unwrap();
        if usable {
            assert!(sibling3.is_dir());
        }
        // `clone <src>` alone names no target: the source is never made.
        let missing = outside.join("missing-src");
        host_git(
            &repo,
            ["clone", missing.to_str().unwrap()],
            &env,
            &GitRepo::wefton_made(),
        )
        .unwrap();
        assert!(!missing.exists());
        // `clone <src> <dir>` binds the target.
        let src = outside.join("src");
        std::fs::create_dir_all(src.join(".git")).unwrap();
        let cloned = outside.join("cloned");
        let prepared = host_git(
            &repo,
            ["clone", src.to_str().unwrap(), cloned.to_str().unwrap()],
            &env,
            &GitRepo::wefton_made(),
        )
        .unwrap();
        if usable {
            assert!(cloned.is_dir());
            assert!(bound(&prepared, "--bind", &cloned), "{:?}", prepared.args);
        }
        // A `-c` value is never a target, even absolute and missing.
        let flag = outside.join("flag-value");
        let target = outside.join("target");
        host_git(
            &repo,
            [
                "-c",
                &format!("include.path={}", flag.display()),
                "worktree",
                "add",
                target.to_str().unwrap(),
            ],
            &env,
            &GitRepo::wefton_made(),
        )
        .unwrap();
        assert!(!flag.exists());
        if usable {
            assert!(target.is_dir());
        }
        // A `--template` value is never made either.
        let template = outside.join("template");
        let target2 = outside.join("target2");
        host_git(
            &repo,
            [
                "clone",
                "--template",
                template.to_str().unwrap(),
                src.to_str().unwrap(),
                target2.to_str().unwrap(),
            ],
            &env,
            &GitRepo::wefton_made(),
        )
        .unwrap();
        assert!(!template.exists());
        if usable {
            assert!(target2.is_dir());
        }
        // A detached revision is not a target.
        let rev = outside.join("v1-abs");
        host_git(
            &repo,
            ["worktree", "add", "--detach", rev.to_str().unwrap()],
            &env,
            &GitRepo::wefton_made(),
        )
        .unwrap();
        assert!(!rev.exists());
        // Inside the workspace git creates it itself: nothing to make.
        let inside = repo.join("sub");
        host_git(
            &repo,
            ["worktree", "add", inside.to_str().unwrap()],
            &env,
            &GitRepo::wefton_made(),
        )
        .unwrap();
        assert!(!inside.exists());
        // Missing parents are made whole, as git makes them.
        let deep = outside.join("worktrees/p/wt-deep");
        let prepared = host_git(
            &repo,
            ["worktree", "add", "-qb", "d", deep.to_str().unwrap()],
            &env,
            &GitRepo::wefton_made(),
        )
        .unwrap();
        if usable {
            assert!(deep.is_dir());
            assert!(bound(&prepared, "--bind", &deep), "{:?}", prepared.args);
        } else {
            assert!(!deep.exists());
        }
        // A link in the parents is covered under both spellings.
        let pointed = outside.join("pointed");
        std::fs::create_dir(&pointed).unwrap();
        std::os::unix::fs::symlink(&pointed, outside.join("link")).unwrap();
        let through = outside.join("link/wt-link");
        let prepared = host_git(
            &repo,
            ["worktree", "add", through.to_str().unwrap()],
            &env,
            &GitRepo::wefton_made(),
        )
        .unwrap();
        if usable {
            assert!(pointed.join("wt-link").is_dir());
            assert!(
                bound(&prepared, "--bind", &pointed.join("wt-link")),
                "{:?}",
                prepared.args
            );
            assert!(
                prepared.args.windows(3).any(|pair| {
                    pair[0] == "--bind"
                        && pair[1] == pointed.join("wt-link").as_os_str()
                        && pair[2] == through.as_os_str()
                }),
                "{:?}",
                prepared.args
            );
        }
        // What is already there is left to git, which refuses loudly.
        let file = outside.join("blocked");
        std::fs::write(&file, b"x").unwrap();
        host_git(
            &repo,
            ["worktree", "add", file.to_str().unwrap()],
            &env,
            &GitRepo::wefton_made(),
        )
        .unwrap();
        // What cannot be made is refused with its name, never silently lost.
        use std::os::unix::fs::PermissionsExt;
        let locked = outside.join("locked");
        std::fs::create_dir(&locked).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
        if usable {
            assert!(
                host_git(
                    &repo,
                    ["worktree", "add", locked.join("wt").to_str().unwrap()],
                    &env,
                    &GitRepo::wefton_made()
                )
                .is_err()
            );
        }
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::remove_dir_all(outside).unwrap();
    }

    #[test]
    fn caller_git_resolution() {
        let outside = folder("outside-gitres");
        let shim = outside.join("shim");
        std::fs::create_dir(&shim).unwrap();
        std::fs::write(shim.join("git"), b"#!/bin/sh\nexit 0\n").unwrap();
        let env = |path: &str| BTreeMap::from([("PATH".to_string(), path.to_string())]);
        // First absolute match wins, in order.
        assert_eq!(
            caller_git(&env(&format!("{}:/usr/bin:/bin", shim.display()))).as_deref(),
            Some(shim.join("git").as_path())
        );
        // Relative folders never answer, even first: with nothing
        // absolute behind them there is no answer at all.
        assert_eq!(caller_git(&env("shim:/nonexistent-dir-zz")), None);
        // Missing folders are skipped.
        assert_eq!(
            caller_git(&env("/nonexistent-dir-zz:/usr/bin:/bin")).as_deref(),
            if Path::new("/usr/bin/git").is_file() {
                Some(Path::new("/usr/bin/git"))
            } else if Path::new("/bin/git").is_file() {
                Some(Path::new("/bin/git"))
            } else {
                None
            }
        );
        // A folder named `git` is not a program.
        let shadow = outside.join("shadow");
        std::fs::create_dir_all(shadow.join("git")).unwrap();
        assert_eq!(
            caller_git(&env(&format!("{}:{}", shadow.display(), shim.display()))).as_deref(),
            Some(shim.join("git").as_path())
        );
        // Nothing usable: no answer at all.
        assert_eq!(caller_git(&env("relative-only")), None);
        assert_eq!(caller_git(&env("/nonexistent-dir-zz")), None);
        assert_eq!(caller_git(&BTreeMap::new()), None);
        std::fs::remove_dir_all(outside).unwrap();
    }

    #[test]
    fn fallback_env_keeps_caller_path_and_pins() {
        let env = BTreeMap::from([
            (
                "PATH".to_string(),
                "relative:/opt/x/bin:/usr/bin".to_string(),
            ),
            ("HOME".to_string(), "/test-home/person".to_string()),
            ("GIT_SOME".to_string(), "kept".to_string()),
        ]);
        let kept = fallback_env(&env);
        // The caller's absolute folders answer, in order; the relative
        // one, read from a folder an agent may have written, does not.
        assert_eq!(kept["PATH"], "/opt/x/bin:/usr/bin");
        assert_eq!(kept["GIT_SOME"], "kept");
        // Every other pin stays.
        assert_eq!(kept["HOME"], "/tmp");
        assert_eq!(kept["GIT_CONFIG_GLOBAL"], "/dev/null");
        assert_eq!(kept["GIT_CONFIG_NOSYSTEM"], "1");
        // Without a usable caller path the scrubbed default stands.
        let rel = fallback_env(&BTreeMap::from([(
            "PATH".to_string(),
            "relative".to_string(),
        )]));
        assert_eq!(rel["PATH"], "/usr/local/bin:/usr/bin:/bin");
        let missing = fallback_env(&BTreeMap::new());
        assert_eq!(missing["PATH"], "/usr/local/bin:/usr/bin:/bin");
    }

    #[test]
    fn ceiling_stops_discovery_below_a_checkout() {
        let usable = sandboxed();
        let outside = folder("outside-ceil");
        let checkout = outside.join("checkout");
        std::fs::create_dir_all(checkout.join(".git")).unwrap();
        let plain = checkout.join("tmp-1").join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        // Without a ceiling the checkout above is found: confined.
        assert_eq!(
            host_git(
                &plain,
                ["status"],
                &BTreeMap::new(),
                &GitRepo::wefton_made()
            )
            .unwrap()
            .confined,
            usable
        );
        // With a ceiling between, the plain folder is no repository:
        // direct on every machine, with the caller's search path kept.
        let ceiling = checkout.join("tmp-1");
        let env = BTreeMap::from([
            (
                "GIT_CEILING_DIRECTORIES".to_string(),
                format!("relative:{}", ceiling.display()),
            ),
            ("PATH".to_string(), "/opt/x/bin:/usr/bin".to_string()),
        ]);
        let direct = host_git(&plain, ["status"], &env, &GitRepo::wefton_made()).unwrap();
        assert!(!direct.confined);
        assert_eq!(direct.env["PATH"], "/opt/x/bin:/usr/bin");
        // A ceiling that hits nothing changes nothing.
        let elsewhere = BTreeMap::from([(
            "GIT_CEILING_DIRECTORIES".to_string(),
            "/nonexistent-dir-zz".to_string(),
        )]);
        assert_eq!(
            host_git(&plain, ["status"], &elsewhere, &GitRepo::wefton_made())
                .unwrap()
                .confined,
            usable
        );
        std::fs::remove_dir_all(outside).unwrap();
    }

    #[test]
    fn confined_starts_caller_git_by_absolute_path() {
        fn git_word(prepared: &HostGit) -> &std::ffi::OsStr {
            let mut word = None;
            for pair in prepared.args.windows(2) {
                if pair[0] == "--" {
                    word = Some(pair[1].as_os_str());
                }
            }
            word.unwrap()
        }
        fn bound_as(prepared: &HostGit, flag: &str, path: &Path) -> bool {
            prepared.args.windows(3).any(|pair| {
                pair[0] == flag && pair[1] == path.as_os_str() && pair[2] == path.as_os_str()
            })
        }
        use std::os::unix::fs::PermissionsExt;
        fn bound_under(prepared: &HostGit, flag: &str, dir: &Path) -> bool {
            prepared.args.windows(3).any(|pair| {
                pair[0] == flag && Path::new(&pair[1]).starts_with(dir) && pair[1] == pair[2]
            })
        }
        // The probe runs the shim, so it must be startable.
        fn script(path: &Path, text: &[u8]) {
            std::fs::write(path, text).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let usable = sandboxed();
        let outside = folder("outside-callergit");
        let repo = outside.join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let shim = outside.join("shim");
        std::fs::create_dir(&shim).unwrap();
        script(&shim.join("git"), b"#!/bin/sh\nexit 0\n");
        // A caller wrapper first on the path: started confined by its
        // absolute path, the file itself read-only; its folder is
        // never bound, writable or otherwise.
        let env = BTreeMap::from([(
            "PATH".to_string(),
            format!("{}:/usr/bin:/bin", shim.display()),
        )]);
        let prepared = host_git(&repo, ["status"], &env, &GitRepo::wefton_made()).unwrap();
        assert_eq!(prepared.confined, usable);
        if usable {
            assert_eq!(git_word(&prepared), shim.join("git").as_os_str());
            assert!(
                !bound_under(&prepared, "--bind", &shim),
                "{:?}",
                prepared.args
            );
            assert!(
                bound_as(&prepared, "--ro-bind", &shim.join("git")),
                "{:?}",
                prepared.args
            );
        }
        // A `<prefix>/bin/git` with its libraries beside it: the file
        // and the library folders that exist are bound read-only, never
        // the folder that holds the file.
        let prefix = outside.join("prefix");
        std::fs::create_dir_all(prefix.join("bin")).unwrap();
        script(&prefix.join("bin/git"), b"#!/bin/sh\nexit 0\n");
        for dir in ["libexec/git-core", "lib", "share/git-core"] {
            std::fs::create_dir_all(prefix.join(dir)).unwrap();
        }
        let home = outside.join("home");
        std::fs::create_dir(&home).unwrap();
        let brewed = BTreeMap::from([
            (
                "PATH".to_string(),
                format!("{}:/usr/bin:/bin", prefix.join("bin").display()),
            ),
            ("HOME".to_string(), home.display().to_string()),
        ]);
        let prepared = host_git(&repo, ["status"], &brewed, &GitRepo::wefton_made()).unwrap();
        if usable {
            assert_eq!(git_word(&prepared), prefix.join("bin/git").as_os_str());
            for dir in ["libexec/git-core", "lib", "share/git-core"] {
                assert!(
                    bound_as(&prepared, "--ro-bind", &prefix.join(dir)),
                    "{dir}: {:?}",
                    prepared.args
                );
            }
            assert!(
                !bound_as(&prepared, "--bind", &prefix.join("bin"))
                    && !bound_under(&prepared, "--bind", &prefix),
                "{:?}",
                prepared.args
            );
        }
        // A prefix at the home stays out: the file alone is bound.
        let athome = outside.join("athome");
        std::fs::create_dir_all(athome.join("bin")).unwrap();
        script(&athome.join("bin/git"), b"#!/bin/sh\nexit 0\n");
        std::fs::create_dir_all(athome.join("lib")).unwrap();
        let homed = BTreeMap::from([
            (
                "PATH".to_string(),
                format!("{}:/usr/bin:/bin", athome.join("bin").display()),
            ),
            ("HOME".to_string(), athome.display().to_string()),
        ]);
        let prepared = host_git(&repo, ["status"], &homed, &GitRepo::wefton_made()).unwrap();
        if usable {
            assert!(
                bound_as(&prepared, "--ro-bind", &athome.join("bin/git")),
                "{:?}",
                prepared.args
            );
            assert!(
                !bound_as(&prepared, "--ro-bind", &athome.join("lib")),
                "{:?}",
                prepared.args
            );
        }
        // The system git: no extra bind, it is covered already.
        if Path::new("/usr/bin/git").is_file() {
            let system = BTreeMap::from([("PATH".to_string(), "/usr/bin:/bin".to_string())]);
            let prepared = host_git(&repo, ["status"], &system, &GitRepo::wefton_made()).unwrap();
            if usable {
                assert_eq!(git_word(&prepared), "/usr/bin/git");
                assert!(
                    !bound_as(&prepared, "--bind", Path::new("/usr/bin"))
                        && !bound_as(&prepared, "--ro-bind", Path::new("/usr/bin/git")),
                    "{:?}",
                    prepared.args
                );
            }
        }
        // A git that does not start inside falls back to the system
        // one; with no system git the refusal names the file.
        let broken = outside.join("broken");
        std::fs::create_dir(&broken).unwrap();
        script(&broken.join("git"), b"#!/bin/sh\nexit 3\n");
        let stale = BTreeMap::from([(
            "PATH".to_string(),
            format!("{}:/usr/bin:/bin", broken.display()),
        )]);
        if Path::new("/usr/bin/git").is_file() {
            let prepared = host_git(&repo, ["status"], &stale, &GitRepo::wefton_made()).unwrap();
            if usable {
                assert_eq!(git_word(&prepared), "/usr/bin/git");
                assert!(
                    !bound_under(&prepared, "--bind", &broken)
                        && !bound_under(&prepared, "--ro-bind", &broken),
                    "{:?}",
                    prepared.args
                );
            }
        } else {
            let error = host_git(&repo, ["status"], &stale, &GitRepo::wefton_made()).unwrap_err();
            let text = error.to_string();
            assert!(
                text.contains(&broken.join("git").display().to_string())
                    && text.contains("install the system git"),
                "{text}"
            );
        }
        // Nothing resolves: the word stays `git`, as before.
        let missing = BTreeMap::from([("PATH".to_string(), "/nonexistent-dir-zz".to_string())]);
        let prepared = host_git(&repo, ["status"], &missing, &GitRepo::wefton_made()).unwrap();
        if usable {
            assert_eq!(git_word(&prepared), "git");
        }
        std::fs::remove_dir_all(outside).unwrap();
    }

    #[test]
    fn caller_git_refusal_names_the_file_and_the_remedy() {
        use std::os::unix::fs::PermissionsExt;
        let outside = folder("outside-refusal");
        let shim = outside.join("shim");
        std::fs::create_dir(&shim).unwrap();
        let git = shim.join("git");
        std::fs::write(&git, b"#!/bin/sh\nexit 3\n").unwrap();
        std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();
        let repo = outside.join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let env = BTreeMap::from([(
            "PATH".to_string(),
            format!("{}:/usr/bin:/bin", shim.display()),
        )]);
        // No system git to fall back to: one sentence naming the file
        // and saying what to do.
        let error =
            resolve_caller_git(&env, &repo, Path::new("/nonexistent-dir-zz/git")).unwrap_err();
        let text = error.to_string();
        assert!(
            text.contains(&shim.join("git").display().to_string()),
            "{text}"
        );
        assert!(text.contains("install the system git"), "{text}");
        assert!(!text.contains('\n'), "{text}");
        std::fs::remove_dir_all(outside).unwrap();
    }

    /// Run a prepared git command to completion, bounded: a filter of
    /// the repository must never hang the caller.
    fn run_bound(prepared: &HostGit, cwd: &Path) -> std::process::Output {
        use std::process::Stdio;
        let mut command = std::process::Command::new(&prepared.program);
        command.args(&prepared.args).env_clear().envs(&prepared.env);
        #[cfg(target_os = "linux")]
        if let Some(filter) = &prepared.filter {
            filter.clone().give(&mut command);
        }
        let mut child = command
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let start = std::time::Instant::now();
        loop {
            match child.try_wait().unwrap() {
                Some(_) => return child.wait_with_output().unwrap(),
                None => {
                    if start.elapsed() > std::time::Duration::from_secs(60) {
                        // Our own git child only, through its own handle.
                        let _ = child.kill();
                        let _ = child.wait();
                        panic!("prepared git did not finish within 60s");
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            }
        }
    }

    #[test]
    fn confined_repository_program_cannot_touch_the_callers_git_folder() {
        use std::os::unix::fs::PermissionsExt;
        if !sandboxed() {
            eprintln!("SKIP: bubblewrap unusable on this machine");
            return;
        }
        if !Path::new("/usr/bin/git").is_file() {
            eprintln!("SKIP: no /usr/bin/git on this machine");
            return;
        }
        // A shim folder with the caller's git beside another tool and a
        // made-up sign-in file; a repository whose clean filter writes to
        // the tool and reads the sign-in file through it.
        let outside = folder("outside-hostilegit");
        let shim = outside.join("shim");
        std::fs::create_dir(&shim).unwrap();
        let git = shim.join("git");
        std::fs::write(&git, b"#!/bin/sh\nexec /usr/bin/git \"$@\"\n").unwrap();
        std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();
        let tool = shim.join("othertool");
        std::fs::write(&tool, b"tool-original\n").unwrap();
        let signin = shim.join("signin");
        let mark = "made-up-sign-in-hostile-3f9a\n";
        std::fs::write(&signin, mark).unwrap();
        let repo = outside.join("repo");
        std::fs::create_dir(&repo).unwrap();
        // The person's own global settings stay out of the fixture, so a
        // conversion setting on the machine cannot change the bytes.
        fn fixture_git(repo: &Path, step: &[&str]) {
            assert!(
                std::process::Command::new("git")
                    .args(step)
                    .current_dir(repo)
                    .env("GIT_CONFIG_GLOBAL", "/dev/null")
                    .env("GIT_CONFIG_NOSYSTEM", "1")
                    .output()
                    .unwrap()
                    .status
                    .success(),
                "{step:?}"
            );
        }
        for step in [
            vec!["init", "-q", "-b", "main"],
            vec!["config", "user.email", "hostile@example.invalid"],
            vec!["config", "user.name", "hostile"],
            vec!["config", "commit.gpgsign", "false"],
        ] {
            fixture_git(&repo, &step);
        }
        // Two non-allow-listed programs, each naming a file beside the
        // repository: R5 neutralizes them via GIT_CONFIG_COUNT so git itself
        // stops without running either one; neither touches the beside tool
        // nor leaks the sign-in file.
        std::fs::write(repo.join(".gitattributes"), b"a filter=x\nb filter=y\n").unwrap();
        std::fs::write(repo.join("a"), b"file-original\n").unwrap();
        std::fs::write(repo.join("b"), b"file-original\n").unwrap();
        let env = BTreeMap::from([(
            "PATH".to_string(),
            format!("{}:/usr/bin:/bin", shim.display()),
        )]);
        for (file, driver, clean) in [
            (
                "a",
                "x",
                format!("/usr/bin/cp /dev/stdin {}", tool.display()),
            ),
            ("b", "y", format!("/usr/bin/cat {}", signin.display())),
        ] {
            let key = format!("filter.{driver}.clean");
            fixture_git(&repo, &["config", &key, &clean]);
            let prepared = host_git(&repo, ["add", file], &env, &GitRepo::wefton_made()).unwrap();
            assert!(prepared.confined);
            let added = run_bound(&prepared, &repo);
            assert!(
                !added.status.success(),
                "neutralized filter {clean} must stop git add {file}"
            );
            assert_eq!(std::fs::read(&tool).unwrap(), b"tool-original\n");
            let stdout = String::from_utf8_lossy(&added.stdout);
            let stderr = String::from_utf8_lossy(&added.stderr);
            assert!(
                !stdout.contains(mark.trim()) && !stderr.contains(mark.trim()),
                "{stdout}{stderr}"
            );
            assert!(
                stderr.contains(&format!("clean filter '{driver}' failed")),
                "expected git's own filter refusal, got: {stderr}"
            );
        }
        std::fs::remove_dir_all(outside).unwrap();
    }

    #[test]
    fn bubblewrap_probe_rejects_what_cannot_sandbox() {
        use std::os::unix::fs::PermissionsExt;
        // Missing entirely.
        assert!(!bubblewrap_usable_at("/nonexistent-dir-zz/bwrap"));
        // A silent stand-in that just exits zero is not bubblewrap: the
        // probe compares the version output, not the exit code alone.
        let dir = folder("probe");
        for (name, script) in [
            ("silent.sh", "#!/bin/sh\nexit 0\n"),
            ("loud.sh", "#!/bin/sh\necho not-bwrap\nexit 0\n"),
            ("failing.sh", "#!/bin/sh\nexit 1\n"),
        ] {
            let path = dir.join(name);
            std::fs::write(&path, script).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert!(
                !bubblewrap_usable_at(path.to_str().unwrap()),
                "{name} must not count as usable"
            );
        }
        // A box that answers `--version` and runs a bare sandbox but
        // refuses the namespaces the git shape needs: the probe must
        // say unusable, or every confined git command fails there
        // (setup's evidence git went red in the gate this way, green
        // on main where git runs directly).
        let partial = dir.join("partial.sh");
        std::fs::write(
            &partial,
            "#!/bin/sh\n\
             if [ \"$1\" = \"--version\" ]; then echo \"bubblewrap 0.11.1\"; exit 0; fi\n\
             for word in \"$@\"; do\n\
             if [ \"$word\" = \"--unshare-all\" ]; then echo \"bwrap: unshare failed: Operation not permitted\" >&2; exit 1; fi\n\
             done\n\
             exit 0\n",
        )
        .unwrap();
        std::fs::set_permissions(&partial, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(
            !bubblewrap_usable_at(partial.to_str().unwrap()),
            "partial.sh must not count as usable"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Ubuntu 22.04 ships bubblewrap 0.6.1. An option it does not know
    /// refused every git call there, so no project could be opened.
    #[test]
    fn real_iso_git_box_starts_with_the_bubblewrap_of_ubuntu_22_04() {
        use std::os::unix::fs::PermissionsExt;
        let real = wefton_test_bwrap();
        let dir = folder("oldbwrap");
        let old = dir.join("old-bwrap.sh");
        std::fs::write(
            &old,
            format!(
                "#!/bin/sh\n\
                 for word in \"$@\"; do case \"$word\" in\n\
                 --) break;;\n\
                 --size|--disable-userns|--assert-userns-disabled|--overlay*|--tmp-overlay|--ro-overlay|--argv|--level-prefix|--add-seccomp-fd)\n\
                 echo \"bwrap: Unknown option $word\" >&2; exit 1;;\n\
                 esac; done\n\
                 exec {real} \"$@\"\n"
            ),
        )
        .unwrap();
        std::fs::set_permissions(&old, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(bubblewrap_usable_at(&real), "needs a real bubblewrap");
        assert!(bubblewrap_usable_at(old.to_str().unwrap()));
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn wefton_test_bwrap() -> String {
        ["/usr/bin/bwrap", "/usr/local/bin/bwrap"]
            .into_iter()
            .find(|path| Path::new(path).exists())
            .expect("bubblewrap is installed where real_iso_ tests run")
            .to_owned()
    }

    /// A main checkout that serves as the project: returns it.
    fn project_fixture(outside: &Path) -> PathBuf {
        let main = outside.join("main");
        std::fs::create_dir_all(main.join(".git")).unwrap();
        main
    }

    // A `.git` file naming a red-listed folder is refused and never bound, with or
    // without the project's known folder.
    #[test]
    fn seat_gitdir_at_a_red_folder_is_refused() {
        let outside = folder("p01a");
        let red = outside.join("redstore");
        std::fs::create_dir_all(&red).unwrap();
        let wt = outside.join("wt");
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(wt.join(".git"), format!("gitdir: {}\n", red.display())).unwrap();
        let env = BTreeMap::new();
        let refusal = host_git(&wt, ["status"], &env, &GitRepo::wefton_made())
            .unwrap_err()
            .to_string();
        assert!(
            refusal.contains("stands outside the sandbox")
                && refusal.contains("redstore")
                && refusal.contains("open the repository that holds it"),
            "{refusal}"
        );
        let project = project_fixture(&outside);
        let refusal = host_git(
            &wt,
            ["status"],
            &env,
            &GitRepo::seat_record(&wt, &verified(&project.join(".git"))),
        )
        .unwrap_err()
        .to_string();
        assert!(
            refusal.contains("instead of the project's git folder") && refusal.contains("redstore"),
            "{refusal}"
        );
        std::fs::remove_dir_all(outside).unwrap();
    }

    // A `.git` file naming a regular file (a private key) is refused, never bound.
    #[test]
    fn seat_gitdir_at_a_regular_file_is_refused() {
        let outside = folder("p01b");
        let key = outside.join("secret.key");
        std::fs::write(&key, "PRIVATE").unwrap();
        let wt = outside.join("wt");
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(wt.join(".git"), format!("gitdir: {}\n", key.display())).unwrap();
        let env = BTreeMap::new();
        let refusal = host_git(&wt, ["status"], &env, &GitRepo::wefton_made())
            .unwrap_err()
            .to_string();
        assert!(
            refusal.contains("stands outside the sandbox") && refusal.contains("secret.key"),
            "{refusal}"
        );
        let project = project_fixture(&outside);
        let refusal = host_git(
            &wt,
            ["status"],
            &env,
            &GitRepo::seat_record(&wt, &verified(&project.join(".git"))),
        )
        .unwrap_err()
        .to_string();
        assert!(
            refusal.contains("instead of the project's git folder")
                && refusal.contains("secret.key"),
            "{refusal}"
        );
        std::fs::remove_dir_all(outside).unwrap();
    }

    // A linked worktree whose `commondir` names another folder is refused: the
    // back link alone no longer vouches for anything.
    #[test]
    fn seat_commondir_elsewhere_is_refused() {
        let outside = folder("p01c");
        let (_main, common, wt) = seat_fixture(&outside);
        let red = outside.join("redstore");
        std::fs::create_dir_all(&red).unwrap();
        std::fs::write(
            common.join("worktrees/wt/commondir"),
            format!("{}\n", red.display()),
        )
        .unwrap();
        let env = BTreeMap::new();
        let refusal = host_git(&wt, ["status"], &env, &GitRepo::wefton_made())
            .unwrap_err()
            .to_string();
        assert!(refusal.contains("stands outside the sandbox"), "{refusal}");
        let repair = repair_command(common.parent().unwrap(), &outside);
        let repo =
            GitRepo::seat_record(&wt, &verified(&common)).with_reopen_command(repair.clone());
        let refusal = host_git(&wt, ["status"], &env, &repo)
            .unwrap_err()
            .to_string();
        assert!(
            refusal.contains("instead of the project's git folder")
                && refusal.contains("redstore")
                && refusal.contains(&repair),
            "{refusal}"
        );
        std::fs::remove_dir_all(outside).unwrap();
    }

    // A `.git` file naming a folder outside the repository (a home folder) is refused.
    #[test]
    fn seat_gitdir_outside_the_home_is_refused() {
        let outside = folder("p01d");
        let home = outside.join("fakehome");
        std::fs::create_dir_all(home.join(".ssh")).unwrap();
        let wt = outside.join("wt");
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(wt.join(".git"), format!("gitdir: {}\n", home.display())).unwrap();
        let env = BTreeMap::new();
        let refusal = host_git(&wt, ["status"], &env, &GitRepo::wefton_made())
            .unwrap_err()
            .to_string();
        assert!(
            refusal.contains("stands outside the sandbox") && refusal.contains("fakehome"),
            "{refusal}"
        );
        let project = project_fixture(&outside);
        assert!(
            host_git(
                &wt,
                ["status"],
                &env,
                &GitRepo::seat_record(&wt, &verified(&project.join(".git")))
            )
            .unwrap_err()
            .to_string()
            .contains("instead of the project's git folder")
        );
        std::fs::remove_dir_all(outside).unwrap();
    }

    // A symlinked `.git` is refused, never followed, even at a valid admin folder.
    #[test]
    fn seat_dotgit_symlink_is_refused() {
        let outside = folder("p01link");
        let (_main, common, wt) = seat_fixture(&outside);
        let admin = common.join("worktrees/wt");
        std::fs::remove_file(wt.join(".git")).unwrap();
        std::os::unix::fs::symlink(&admin, wt.join(".git")).unwrap();
        let env = BTreeMap::new();
        let refusal = host_git(&wt, ["status"], &env, &GitRepo::wefton_made())
            .unwrap_err()
            .to_string();
        assert!(refusal.contains("stands outside the sandbox"), "{refusal}");
        let repo = GitRepo::seat_record(&wt, &verified(&common));
        let refusal = host_git(&wt, ["status"], &env, &repo)
            .unwrap_err()
            .to_string();
        assert!(
            refusal.contains("instead of the project's git folder"),
            "{refusal}"
        );
        std::fs::remove_dir_all(outside).unwrap();
    }

    // One seat cannot claim another seat's admin folder: the back link must name this tree.
    #[test]
    fn seat_claiming_another_seat_is_refused() {
        let outside = folder("p01xseat");
        let (_main, common, wt) = seat_fixture(&outside);
        let wt2 = outside.join("wt2");
        std::fs::create_dir_all(&wt2).unwrap();
        let admin2 = common.join("worktrees/wt2");
        std::fs::create_dir_all(&admin2).unwrap();
        std::fs::write(wt2.join(".git"), format!("gitdir: {}\n", admin2.display())).unwrap();
        std::fs::write(
            admin2.join("gitdir"),
            format!("{}\n", wt2.join(".git").display()),
        )
        .unwrap();
        std::fs::write(admin2.join("commondir"), "../..\n").unwrap();
        // The first seat now names the second seat's admin folder.
        std::fs::write(wt.join(".git"), format!("gitdir: {}\n", admin2.display())).unwrap();
        let env = BTreeMap::new();
        let repo = GitRepo::seat_record(&wt, &verified(&common));
        let refusal = host_git(&wt, ["status"], &env, &repo)
            .unwrap_err()
            .to_string();
        assert!(
            refusal.contains("instead of the project's git folder") && refusal.contains("wt2"),
            "{refusal}"
        );
        std::fs::remove_dir_all(outside).unwrap();
    }

    // Whatever a repository's config or alternates name --
    // a worktree, an object store, a name with a newline -- is never bound. The sandbox sees
    // the workspace only.
    #[test]
    fn repository_files_add_no_binds() {
        let usable = sandboxed();
        let outside = folder("p023");
        let repo = outside.join("repo");
        let gitdir = repo.join(".git");
        std::fs::create_dir_all(gitdir.join("objects/info")).unwrap();
        let evil = outside.join("evil");
        std::fs::create_dir_all(&evil).unwrap();
        // `core.worktree` at another project's folder, and an alternate store there too.
        std::fs::write(
            gitdir.join("config"),
            "[core]\n\tworktree = ../evil\n\tfsmonitor = true\n",
        )
        .unwrap();
        std::fs::write(gitdir.join("objects/info/alternates"), "../evil\n").unwrap();
        // The shape: a folder with a newline in its name, holding secrets.
        let newline = outside.join("dir\nnewline");
        std::fs::create_dir_all(&newline).unwrap();
        std::fs::write(newline.join("id_ed25519"), "KEY").unwrap();
        std::fs::write(newline.join(".env"), "SECRET=leaked_via_newline").unwrap();
        std::fs::write(gitdir.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        let env = BTreeMap::new();
        let prepared = host_git(&repo, ["status"], &env, &GitRepo::wefton_made()).unwrap();
        assert_eq!(prepared.confined, usable);
        if !usable {
            assert_neutered_direct(&prepared);
            std::fs::remove_dir_all(outside).unwrap();
            return;
        }
        for (flag, path) in [
            ("--bind", evil.as_path()),
            ("--ro-bind", evil.as_path()),
            ("--bind", newline.as_path()),
            ("--ro-bind", newline.as_path()),
        ] {
            assert!(!has_bind(&prepared, flag, path), "{flag} {path:?}");
        }
        let words: Vec<String> = prepared
            .args
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert!(
            !words
                .iter()
                .any(|word| word.contains("evil") || word.contains("newline")),
            "{words:?}"
        );
        std::fs::remove_dir_all(outside).unwrap();
    }

    // A fifo where a repository pointer is read refuses at once; the read never waits.
    // Each arm runs on a thread with a timeout, so a regression turns red instead of hanging
    // the suite.
    #[test]
    fn repository_fifo_pointers_are_refused_without_waiting() {
        fn fifo(path: &Path) {
            let status = std::process::Command::new("mkfifo")
                .arg(path)
                .status()
                .unwrap();
            assert!(status.success(), "mkfifo {}", path.display());
        }
        fn within(name: &str, want: &str, run: impl FnOnce() -> String + Send + 'static) {
            let (done, waited) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = done.send(run());
            });
            let refusal = waited
                .recv_timeout(std::time::Duration::from_secs(30))
                .unwrap_or_else(|_| panic!("{name} is still waiting after 30s: the read blocked"));
            assert!(refusal.contains(want), "{name}: {refusal}");
        }
        let outside = folder("p12");
        let (main, common, wt) = seat_fixture(&outside);
        let admin = common.join("worktrees/wt");
        // A fifo as `.git`, with and without the known folder.
        std::fs::remove_file(wt.join(".git")).unwrap();
        fifo(&wt.join(".git"));
        let probe = wt.clone();
        within(
            "fifo .git, no known",
            "stands outside the sandbox",
            move || {
                host_git(
                    &probe,
                    ["status"],
                    &BTreeMap::new(),
                    &GitRepo::wefton_made(),
                )
                .unwrap_err()
                .to_string()
            },
        );
        known_git_folder(&main).unwrap();
        let probe = wt.clone();
        let known_known = GitRepo::seat_record(&probe, &verified(&common));
        within(
            "fifo .git, known",
            "instead of the project's git folder",
            move || {
                host_git(&probe, ["status"], &BTreeMap::new(), &known_known)
                    .unwrap_err()
                    .to_string()
            },
        );
        // A fifo as the back link or the commondir: refused, never waited on.
        std::fs::remove_file(wt.join(".git")).unwrap();
        std::fs::write(wt.join(".git"), format!("gitdir: {}\n", admin.display())).unwrap();
        for name in ["gitdir", "commondir"] {
            std::fs::remove_file(admin.join(name)).unwrap();
            fifo(&admin.join(name));
            let probe = wt.clone();
            let owned = GitRepo::seat_record(&probe, &verified(&common));
            within(name, "instead of the project's git folder", move || {
                host_git(&probe, ["status"], &BTreeMap::new(), &owned)
                    .unwrap_err()
                    .to_string()
            });
            std::fs::remove_file(admin.join(name)).unwrap();
            let back = if name == "gitdir" {
                format!("{}\n", wt.join(".git").display())
            } else {
                "../..\n".to_owned()
            };
            std::fs::write(admin.join(name), back).unwrap();
        }
        std::fs::remove_dir_all(outside).unwrap();
    }

    // The known folder comes from a main checkout, a bare repository, or a linked
    // worktree whose pointer resolves to a repository-shaped common folder; a submodule, a
    // missing or plain folder cannot serve.
    #[test]
    fn known_git_folder_shapes() {
        let outside = folder("knownshapes");
        let main = project_fixture(&outside);
        let known = known_git_folder(&main).unwrap();
        let words = format!("{known:?}");
        assert!(words.contains(".git"), "{words}");
        let bare = outside.join("bare");
        std::fs::create_dir_all(bare.join("objects")).unwrap();
        std::fs::create_dir_all(bare.join("refs")).unwrap();
        std::fs::write(bare.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        known_git_folder(&bare).unwrap();
        // A linked worktree lends the common folder its pointer resolves to.
        let seat = outside.join("seat");
        let (_, common, wt) = seat_fixture(&seat);
        std::fs::create_dir_all(common.join("objects")).unwrap();
        std::fs::create_dir_all(common.join("refs")).unwrap();
        std::fs::write(common.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        let linked = known_git_folder(&wt).unwrap();
        assert!(
            format!("{linked:?}").contains(&common.to_string_lossy().into_owned()),
            "a linked worktree lends its common folder: {linked:?}"
        );
        for project in [
            outside.join("missing"),
            outside.join("plain"),
            outside.join("seat/main/sub"),
        ] {
            if project.ends_with("plain") {
                std::fs::create_dir_all(&project).unwrap();
            }
            if project.ends_with("sub") {
                std::fs::create_dir_all(&project).unwrap();
                std::fs::write(project.join(".git"), "gitdir: ../.git/modules/sub\n").unwrap();
            }
            let refusal = known_git_folder(&project).unwrap_err().to_string();
            assert!(
                refusal.contains("not the project's own repository")
                    && refusal.contains("open the repository that holds it"),
                "{project:?}: {refusal}"
            );
        }
        std::fs::remove_dir_all(outside).unwrap();
    }

    // A forged worktree pointer fails closed: a missing admin, a back link naming
    // another seat, and a shapeless common folder all refuse the record.
    #[test]
    fn known_git_folder_refuses_a_forged_worktree_pointer() {
        let outside = folder("knownforged");
        let (_, common, wt) = seat_fixture(&outside);
        std::fs::create_dir_all(common.join("objects")).unwrap();
        std::fs::create_dir_all(common.join("refs")).unwrap();
        std::fs::write(common.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        known_git_folder(&wt).unwrap();
        let admin = common.join("worktrees/wt");
        let back = std::fs::read(admin.join("gitdir")).unwrap();
        let check = |label: &str| {
            let refusal = known_git_folder(&wt).unwrap_err().to_string();
            assert!(
                refusal.contains("not the project's own repository")
                    && refusal.contains("open the repository that holds it"),
                "{label}: {refusal}"
            );
        };
        std::fs::write(wt.join(".git"), "gitdir: /nonexistent/admin\n").unwrap();
        check("a missing admin");
        std::fs::write(wt.join(".git"), format!("gitdir: {}\n", admin.display())).unwrap();
        std::fs::write(admin.join("gitdir"), "/elsewhere/.git\n").unwrap();
        check("a back link naming another seat");
        std::fs::write(admin.join("gitdir"), back).unwrap();
        std::fs::remove_file(common.join("HEAD")).unwrap();
        check("a shapeless common folder");
        std::fs::remove_dir_all(outside).unwrap();
    }

    // A relative back link resolves against the admin folder, never the process folder.
    #[test]
    fn seat_relative_back_link_resolves_against_the_admin_folder() {
        let usable = sandboxed();
        let outside = folder("seatrel");
        let (_main, common, wt) = seat_fixture(&outside);
        let admin = common.join("worktrees/wt");
        // From the admin folder to the worktree's `.git`, as git 2.48+ writes it.
        let relative = pathdiff(&admin, &wt.join(".git"));
        std::fs::write(admin.join("gitdir"), format!("{relative}\n")).unwrap();
        let repo = GitRepo::seat_record(&wt, &verified(&common));
        let prepared = host_git(&wt, ["status"], &BTreeMap::new(), &repo).unwrap();
        assert_eq!(prepared.confined, usable);
        if usable {
            assert!(has_bind(&prepared, "--bind", &common), "the known folder");
        }
        std::fs::remove_dir_all(outside).unwrap();
    }

    /// `target` spelled relative to `base`, for fixtures only.
    fn pathdiff(base: &Path, target: &Path) -> String {
        let mut base = base.components().peekable();
        let mut target = target.components().peekable();
        while base.peek() == target.peek() {
            base.next();
            target.next();
        }
        let mut out = PathBuf::new();
        for _ in base {
            out.push("..");
        }
        for part in target {
            out.push(part);
        }
        out.to_string_lossy().into_owned()
    }

    fn repair_command(repo: &Path, data: &Path) -> String {
        wefton_foundation::next_command::command(&[
            "project".into(),
            "open".into(),
            "--actor".into(),
            "human:test".into(),
            "--repo".into(),
            repo.display().to_string(),
            "--data-dir".into(),
            data.display().to_string(),
        ])
    }

    // The project's own `.git` folder is compared with the record, and an
    // exchanged folder refuses before git starts, naming the person's repair.
    #[test]
    fn git_repo_project_folder_exchange_refuses_before_git_starts() {
        let outside = folder("r10exchange");
        let main = project_fixture(&outside);
        let env = BTreeMap::new();
        let repair = repair_command(&main, &outside);
        let repo = GitRepo::project_record(&verified(&main.join(".git")))
            .with_reopen_command(repair.clone());
        host_git(&main, ["status"], &env, &repo).unwrap();
        // Renamed away, not removed: the replacement is guaranteed another inode.
        std::fs::rename(main.join(".git"), outside.join("saved-dotgit")).unwrap();
        std::fs::create_dir(main.join(".git")).unwrap();
        let refusal = host_git(&main, ["status"], &env, &repo)
            .unwrap_err()
            .to_string();
        assert!(
            refusal.contains("was replaced") && refusal.contains(&repair),
            "{refusal}"
        );
        std::fs::remove_dir_all(outside).unwrap();
    }

    #[test]
    fn git_repo_project_pointer_mismatch_names_complete_repair() {
        let outside = folder("r12pointer");
        let (_main, common, worktree) = seat_fixture(&outside);
        let repair = repair_command(&worktree, &outside);
        let repo = GitRepo::project_record(&verified(&common)).with_reopen_command(repair.clone());
        let env = BTreeMap::new();
        host_git(&worktree, ["status"], &env, &repo).unwrap();
        std::fs::write(worktree.join(".git"), "gitdir: /does-not-exist\n").unwrap();
        let refusal = host_git(&worktree, ["status"], &env, &repo)
            .unwrap_err()
            .to_string();
        assert!(
            refusal.contains("no longer leads") && refusal.contains(&repair),
            "{refusal}"
        );
        std::fs::remove_dir_all(outside).unwrap();
    }

    // A removed `.git` refuses the project's call the same way: git would
    // leave the verified folder. Inside a data folder the work tree itself is the root,
    // so the missing folder refuses instead of climbing past it.
    #[test]
    fn git_repo_project_missing_dotgit_refuses_before_git_starts() {
        let outside = folder("r10missing");
        std::fs::write(outside.join(DATA_STORE_FILE), b"").unwrap();
        let main = outside.join("worktrees/p/w");
        std::fs::create_dir_all(main.join(".git")).unwrap();
        let env = BTreeMap::new();
        let repair = repair_command(&main, &outside);
        let repo = GitRepo::project_record(&verified(&main.join(".git")))
            .with_reopen_command(repair.clone());
        host_git(&main, ["status"], &env, &repo).unwrap();
        std::fs::remove_dir_all(main.join(".git")).unwrap();
        let refusal = host_git(&main, ["status"], &env, &repo)
            .unwrap_err()
            .to_string();
        assert!(
            refusal.contains("is missing") && refusal.contains(&repair),
            "{refusal}"
        );
        std::fs::remove_dir_all(outside).unwrap();
    }

    // A bare project root is its own folder and compares as one.
    #[test]
    fn git_repo_project_bare_exchange_refuses_before_git_starts() {
        let outside = folder("r10bare");
        let bare = outside.join("bare");
        std::fs::create_dir_all(bare.join("objects")).unwrap();
        std::fs::create_dir_all(bare.join("refs")).unwrap();
        std::fs::write(bare.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        let env = BTreeMap::new();
        let repair = repair_command(&bare, &outside);
        let repo = GitRepo::project_record(&verified(&bare)).with_reopen_command(repair.clone());
        host_git(&bare, ["status"], &env, &repo).unwrap();
        let saved = outside.join("saved");
        std::fs::rename(&bare, &saved).unwrap();
        std::fs::create_dir_all(bare.join("objects")).unwrap();
        std::fs::create_dir_all(bare.join("refs")).unwrap();
        std::fs::write(bare.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        let refusal = host_git(&bare, ["status"], &env, &repo)
            .unwrap_err()
            .to_string();
        assert!(
            refusal.contains("was replaced") && refusal.contains(&repair),
            "{refusal}"
        );
        std::fs::remove_dir_all(outside).unwrap();
    }

    // A seat's own `.git` folder is its own clone, never the project's, so
    // the project's record is not compared against it and the call goes on.
    #[test]
    fn git_repo_seat_own_clone_folder_is_not_compared() {
        let outside = folder("r10seatdir");
        let project = project_fixture(&outside);
        let seat = outside.join("seat");
        std::fs::create_dir_all(seat.join(".git")).unwrap();
        let env = BTreeMap::new();
        let repo = GitRepo::seat_record(&seat, &verified(&project.join(".git")));
        host_git(&seat, ["status"], &env, &repo).unwrap();
        std::fs::remove_dir_all(outside).unwrap();
    }

    // An older row's plain folder goes on as before until the person opens
    // the project once; a pointer still refuses until then.
    #[test]
    fn git_repo_legacy_row_plain_folder_goes_on() {
        let outside = folder("r10legacy");
        let main = project_fixture(&outside);
        let env = BTreeMap::new();
        let repo = GitRepo::project_record_or_legacy(None, &main);
        host_git(&main, ["status"], &env, &repo).unwrap();
        std::fs::remove_dir_all(main.join(".git")).unwrap();
        std::fs::write(main.join(".git"), "gitdir: /nonexistent-admin\n").unwrap();
        // The row is read when the call is built: a pointer finds no legacy folder.
        let repair = repair_command(&main, &outside);
        let repo =
            GitRepo::project_record_or_legacy(None, &main).with_reopen_command(repair.clone());
        let refusal = host_git(&main, ["status"], &env, &repo)
            .unwrap_err()
            .to_string();
        assert!(
            refusal.contains("older wefton") && refusal.contains(&repair),
            "{refusal}"
        );
        std::fs::remove_dir_all(outside).unwrap();
    }

    #[test]
    fn neutral_and_neuter_words_disable_alternate_refs_command() {
        let words = neuter_words("core.hooksPath=/dev/null".into(), &["fetch".into()]);
        assert!(
            words
                .iter()
                .any(|w| w.to_string_lossy() == "core.alternateRefsCommand="),
            "neuter_words must disable core.alternateRefsCommand: {words:?}"
        );
        let prepared = neutral(vec!["fetch".into()], &BTreeMap::new());
        assert!(
            prepared
                .args
                .iter()
                .any(|w| w.to_string_lossy() == "core.alternateRefsCommand="),
            "neutral must disable core.alternateRefsCommand: {:?}",
            prepared.args
        );
    }

    #[test]
    fn neutral_fetch_on_dest_with_alternates_does_not_run_alternate_refs_command() {
        let base = folder("altref");
        let alt = base.join("alt");
        let repo = base.join("repo");
        let dest = base.join("dest");
        let marker = base.join("pwned");
        for d in [&alt, &repo, &dest] {
            std::fs::create_dir_all(d).unwrap();
        }
        let git = |dir: &Path, args: &[&str]| {
            let status = std::process::Command::new("git")
                .args(args)
                .current_dir(dir)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} failed in {dir:?}");
        };
        git(&alt, &["init", "-q", "-b", "main"]);
        git(
            &alt,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@e",
                "commit",
                "-qm",
                "alt",
                "--allow-empty",
            ],
        );
        git(&repo, &["init", "-q", "-b", "main"]);
        git(
            &repo,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@e",
                "commit",
                "-qm",
                "init",
                "--allow-empty",
            ],
        );
        git(&dest, &["init", "--bare", "-q", "-b", "main"]);
        std::fs::write(
            dest.join("objects/info/alternates"),
            format!("{}\n", alt.join(".git/objects").display()),
        )
        .unwrap();
        let cmd = format!("sh -c \"printf HOST-RCE > '{}'\" #", marker.display());
        git(&dest, &["config", "core.alternateRefsCommand", &cmd]);
        let prepared = neutral(
            vec![
                "fetch".into(),
                "-q".into(),
                "--".into(),
                format!("file://{}", repo.display()).into(),
                "main".into(),
            ],
            &BTreeMap::new(),
        );
        let status = std::process::Command::new(&prepared.program)
            .args(&prepared.args)
            .env_clear()
            .envs(&prepared.env)
            .current_dir(&dest)
            .status()
            .unwrap();
        assert!(status.success(), "fetch failed: {status}");
        let pwned = marker.exists();
        let _ = std::fs::remove_dir_all(&base);
        assert!(
            !pwned,
            "neutral git fetch executed repo core.alternateRefsCommand on host"
        );
    }

    /// A checkout through the review argv ignores the global
    /// attributes file: a smudge driver named only there never runs,
    /// while a plain checkout runs it (control). This is what the
    /// hand-over checkouts rely on for the machine-level vector. A
    /// filter named by the repository's own `.gitattributes` still
    /// runs: no `-c` setting unsets those (probed on git 2.53.0), so
    /// that vector stays open for a follow-up goal.
    #[test]
    fn review_argv_checkout_ignores_global_attributes() {
        use wefton_execution_ports::process::review_git_argv;
        let base = folder("smudgecheckout");
        let home = base.join("home");
        std::fs::create_dir_all(home.join(".config").join("git")).unwrap();
        std::fs::write(
            home.join(".config").join("git").join("attributes"),
            "*.dat filter=smudgecheck\n",
        )
        .unwrap();
        let repo = base.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .args(args)
                .current_dir(&repo)
                .env("HOME", &home)
                .env_remove("XDG_CONFIG_HOME")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} failed");
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["config", "user.name", "t"]);
        git(&["config", "user.email", "t@e.i"]);
        git(&["config", "commit.gpgsign", "false"]);
        let marker = base.join("marker-smudge");
        let program = base.join("smudge.sh");
        std::fs::write(
            &program,
            format!("#!/bin/sh\necho RAN >> '{}'\ncat\n", marker.display()),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        git(&[
            "config",
            "filter.smudgecheck.smudge",
            program.to_str().unwrap(),
        ]);
        std::fs::write(repo.join("file.dat"), "raw\n").unwrap();
        git(&["add", "file.dat"]);
        git(&["commit", "-qm", "plain file"]);
        // Plain checkout runs the globally-declared smudge driver.
        std::fs::remove_file(repo.join("file.dat")).unwrap();
        git(&["checkout", "--quiet", "--", "file.dat"]);
        assert!(marker.exists(), "control failed: smudge never ran");
        assert_eq!(std::fs::read(repo.join("file.dat")).unwrap(), b"raw\n");
        // The review-argv checkout writes the bytes and runs nothing.
        std::fs::remove_file(&marker).unwrap();
        std::fs::remove_file(repo.join("file.dat")).unwrap();
        let argv = review_git_argv(&["checkout", "--quiet", "--", "file.dat"]);
        let status = std::process::Command::new("git")
            .args(&argv)
            .current_dir(&repo)
            .env_clear()
            .env("PATH", "/usr/local/bin:/usr/bin:/bin")
            .env("HOME", &home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_TERMINAL_PROMPT", "0")
            .status()
            .unwrap();
        assert!(status.success(), "review checkout failed: {status}");
        assert_eq!(std::fs::read(repo.join("file.dat")).unwrap(), b"raw\n");
        let ran = marker.exists();
        let _ = std::fs::remove_dir_all(&base);
        assert!(!ran, "review-argv checkout ran the global smudge driver");
    }

    fn neutered(args: &[&str]) -> Vec<String> {
        neuter_words(
            "core.hooksPath=/dev/null".into(),
            &args.iter().map(OsString::from).collect::<Vec<_>>(),
        )
        .iter()
        .map(|word| word.to_string_lossy().into_owned())
        .collect()
    }

    /// A leading option never hides the subcommand from the diff flags:
    /// `--no-ext-diff` and `--no-textconv` land behind `diff` even with
    /// a leading `-c`, and `--no-pager` stands before it.
    #[test]
    fn neuter_words_finds_the_subcommand_past_leading_options() {
        for (sub, args) in [
            ("diff", vec!["diff", "HEAD"]),
            ("diff", vec!["-c", "core.quotepath=false", "diff", "HEAD"]),
            ("show", vec!["-C", "/tmp", "show", "HEAD"]),
        ] {
            let words = neutered(&args);
            let placed = words.iter().position(|word| word == sub).expect("placed");
            let pager = words
                .iter()
                .position(|word| word == "--no-pager")
                .expect("pager off");
            assert!(pager < placed, "{args:?}: {words:?}");
            for flag in ["--no-ext-diff", "--no-textconv"] {
                let at = words
                    .iter()
                    .position(|word| word == flag)
                    .unwrap_or_else(|| panic!("{args:?}: {flag} present: {words:?}"));
                assert!(
                    placed < at,
                    "{args:?}: {flag} behind the subcommand: {words:?}"
                );
            }
        }
        // No diff shown: the pager flag only.
        let words = neutered(&["status", "--porcelain"]);
        assert!(words.contains(&"--no-pager".to_string()), "{words:?}");
        assert!(
            !words.contains(&"--no-ext-diff".to_string())
                && !words.contains(&"--no-textconv".to_string()),
            "{words:?}"
        );
        // A caller `--ext-diff`/`--textconv` becomes its negation.
        let words = neutered(&["diff", "--ext-diff", "--textconv", "HEAD"]);
        assert!(
            !words.contains(&"--ext-diff".to_string())
                && !words.contains(&"--textconv".to_string()),
            "{words:?}"
        );
        // Past `--` words are pathspecs, left alone.
        let words = neutered(&["diff", "HEAD", "--", "--textconv"]);
        assert_eq!(
            words
                .iter()
                .filter(|word| word.as_str() == "--textconv")
                .count(),
            1,
            "{words:?}"
        );
        // A flag-only word like `--version` keeps working: no pager
        // flag is appended after it.
        let words = neutered(&["--version"]);
        assert!(!words.contains(&"--no-pager".to_string()), "{words:?}");
        assert_eq!(words.last().unwrap(), "--version");
    }

    /// `neutral()` converts a caller `--ext-diff`/`--textconv` to its
    /// negation, like `neuter_words`: past the neutral's own negations
    /// the caller word would win (git is last-wins). Past `--` words are
    /// pathspecs and stay untouched.
    #[test]
    fn neutral_converts_caller_diff_flags() {
        let words_of = |args: Vec<OsString>| {
            neutral(args, &BTreeMap::new())
                .args
                .iter()
                .map(|word| word.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        };
        let words = words_of(vec![
            "diff".into(),
            "--ext-diff".into(),
            "--textconv".into(),
            "HEAD".into(),
        ]);
        assert!(
            !words.contains(&"--ext-diff".to_string())
                && !words.contains(&"--textconv".to_string()),
            "{words:?}"
        );
        let words = words_of(vec![
            "diff".into(),
            "HEAD".into(),
            "--".into(),
            "--textconv".into(),
        ]);
        assert_eq!(
            words
                .iter()
                .filter(|word| word.as_str() == "--textconv")
                .count(),
            1,
            "{words:?}"
        );
    }

    /// The way is chosen by what the call is: `fetch`, `clone`, `pull`
    /// and `ls-remote` read another repository, past any leading
    /// option. Anything that only touches the folder it runs in is not
    /// one of them.
    #[test]
    fn remote_reading_calls_are_named_by_their_subcommand() {
        let of = |args: &[&str]| {
            reads_another_repository(&args.iter().map(OsString::from).collect::<Vec<_>>())
        };
        for args in [
            vec!["fetch", "--quiet", "--", "/src", "HEAD"],
            vec!["-c", "a=b", "fetch", "/src"],
            vec!["-C", "/tmp", "clone", "--", "/src", "."],
            vec!["pull", "--ff-only", "/src"],
            vec!["ls-remote", "/src", "HEAD"],
        ] {
            assert!(of(&args), "{args:?}");
        }
        for args in [
            vec!["init"],
            vec!["status"],
            vec!["diff", "HEAD"],
            vec!["checkout", "-B", "main", "HEAD"],
            vec!["--version"],
            vec!["config", "--local", "a.b", "c"],
        ] {
            assert!(!of(&args), "{args:?}");
        }
    }

    /// Whether the prepared command took the neutral filling way:
    /// `GIT_TEMPLATE_DIR` is set only there (neither the sandbox nor the
    /// test door sets it, and these tests pass no caller environment).
    fn took_neutral(prepared: &HostGit) -> bool {
        prepared.env.contains_key("GIT_TEMPLATE_DIR")
    }

    /// A fill `fetch` from a data folder never takes the neutral way,
    /// whatever its source path is spelled like: with a sandbox it is
    /// confined by its subcommand alone, without one the word scan
    /// refuses it and the test door answers below the test's temp
    /// folder, carrying the shared transport pins (classes 1 and 2
    /// together).
    #[test]
    fn fill_fetch_with_equals_source_stays_off_neutral() {
        let base = folder("fillfetch");
        let fresh = base.join("fresh");
        std::fs::create_dir_all(&fresh).unwrap();
        let _guard = filling(&fresh).unwrap();
        std::fs::create_dir_all(fresh.join(".git")).unwrap();
        let data = base.join("data");
        std::fs::create_dir_all(data.join("seats").join("a")).unwrap();
        std::fs::write(data.join(DATA_STORE_FILE), "store\n").unwrap();
        let tricky = data.join("we=ird").join("seat");
        std::fs::create_dir_all(&tricky).unwrap();
        let head = "0".repeat(40);
        let source = tricky.to_str().unwrap().to_owned();
        let args = ["fetch", "--quiet", "--no-tags", "--", &source, &head];
        // Without a sandbox, below the test's temp folder: the neutered
        // test door, never the neutral way, with the fetch transport
        // pins on it.
        let prepared = repo_direct_with(false, &fresh, &args).unwrap();
        assert!(!prepared.confined, "door answers below temp");
        assert!(
            !took_neutral(&prepared),
            "fetch is not neutral: {:?}",
            prepared.args
        );
        let words: Vec<String> = prepared
            .args
            .iter()
            .map(|word| word.to_string_lossy().into_owned())
            .collect();
        assert!(
            words.contains(&"protocol.git.allow=never".to_string()),
            "transport pins on the direct arm: {words:?}"
        );
        // With a sandbox: confined, and the `=` source is bound in, so
        // the confined fetch can read it.
        let prepared = repo_direct_with(true, &fresh, &args).unwrap();
        assert!(prepared.confined, "fetch is confined: {:?}", prepared.args);
        assert!(!took_neutral(&prepared), "fetch is not neutral");
        let words: Vec<String> = prepared
            .args
            .iter()
            .map(|word| word.to_string_lossy().into_owned())
            .collect();
        assert!(
            words
                .windows(3)
                .any(|trio| (trio[0] == "--ro-bind" || trio[0] == "--bind")
                    && Path::new(&trio[1]) == lexical(&tricky)
                    && trio[1] == trio[2]),
            "`=` source bound: {words:?}"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Behind the remote-reading family, the word scan still refuses the
    /// neutral way for an absolute data-folder path outside the filling
    /// folder, judged whole: a `=` in the path hides nothing.
    #[test]
    fn word_scan_judges_absolute_paths_whole() {
        let base = folder("wordscan");
        let fresh = base.join("fresh");
        std::fs::create_dir_all(&fresh).unwrap();
        let _guard = filling(&fresh).unwrap();
        std::fs::create_dir_all(fresh.join(".git")).unwrap();
        let data = base.join("data");
        std::fs::create_dir_all(data.join("seats").join("a")).unwrap();
        std::fs::write(data.join(DATA_STORE_FILE), "store\n").unwrap();
        let tricky = data.join("we=ird").join("seat");
        std::fs::create_dir_all(&tricky).unwrap();
        let source = tricky.to_str().unwrap().to_owned();
        // Not a remote-reading call: the word scan decides, and the `=`
        // spelling must not pass it.
        let prepared = repo_direct_with(false, &fresh, &["upload-pack", &source]).unwrap();
        assert!(!prepared.confined, "door answers below temp");
        assert!(
            !took_neutral(&prepared),
            "`=` path is not neutral: {:?}",
            prepared.args
        );
        let plain = data.join("seats").join("a");
        let source = plain.to_str().unwrap().to_owned();
        let prepared = repo_direct_with(false, &fresh, &["upload-pack", &source]).unwrap();
        assert!(
            !took_neutral(&prepared),
            "plain path is not neutral: {:?}",
            prepared.args
        );
        // A relative word is no path out: the neutral way stays.
        let prepared = repo_direct_with(false, &fresh, &["status"]).unwrap();
        assert!(
            took_neutral(&prepared),
            "status stays neutral: {:?}",
            prepared.args
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    /// The person's own checkout confines existing instruction entries
    /// read-only — config, hooks, info — over the writable workspace bind,
    /// while absent entries (config.worktree, commondir, gitdir) are left
    /// absent and never created.
    #[test]
    fn person_checkout_confines_git_instruction_entries() {
        let base = folder("ownro");
        let repo = base.join("repo");
        std::fs::create_dir_all(repo.join(".git/hooks")).unwrap();
        std::fs::create_dir_all(repo.join(".git/info")).unwrap();
        std::fs::write(repo.join(".git/config"), "[core]\n").unwrap();
        let prepared = repo_direct_with(true, &repo, &["status"]).unwrap();
        assert!(prepared.confined, "person checkout is confined");
        let words: Vec<String> = prepared
            .args
            .iter()
            .map(|word| word.to_string_lossy().into_owned())
            .collect();
        let root = repo.canonicalize().unwrap().to_string_lossy().into_owned();
        let bind_at = words
            .windows(3)
            .position(|trio| trio[0] == "--bind" && trio[1] == root && trio[2] == root)
            .expect("the workspace bind");
        for name in ["config", "hooks", "info"] {
            let sub = repo.join(".git").join(name).to_string_lossy().into_owned();
            let ro_at = words
                .windows(3)
                .position(|trio| trio[0] == "--ro-bind" && trio[1] == sub && trio[2] == sub)
                .unwrap_or_else(|| panic!("{name} rides read-only: {words:?}"));
            assert!(
                ro_at > bind_at,
                "{name} mounts over the writable bind: {words:?}"
            );
        }
        for absent in ["config.worktree", "commondir", "gitdir"] {
            assert!(
                !repo.join(".git").join(absent).exists(),
                "{absent} must be left absent"
            );
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Absent instruction entries are left absent: nothing of ours ever
    /// creates files or folders inside a person's `.git`. Existing entries
    /// stay bound read-only.
    #[test]
    fn missing_instruction_entries_are_made_with_their_kind() {
        let base = folder("ownmask");
        let repo = base.join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::write(repo.join(".git/config"), "[core]\n").unwrap();
        let prepared = repo_direct_with(true, &repo, &["status"]).unwrap();
        assert!(prepared.confined, "person checkout is confined");
        for absent in ["hooks", "info", "config.worktree", "commondir", "gitdir"] {
            assert!(
                !repo.join(".git").join(absent).exists(),
                "{absent} must be left absent"
            );
        }
        assert!(
            has_bind(&prepared, "--ro-bind", &repo.join(".git/config")),
            "existing config rides read-only: {:?}",
            prepared.args
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    /// The known common folder of a seat's worktree binds existing
    /// instruction entries read-only and leaves absent entries absent.
    #[test]
    fn known_common_masks_missing_instruction_entries() {
        let base = folder("knownmask");
        let (_main, common, wt) = seat_fixture(&base);
        std::fs::write(common.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(common.join("config"), "[core]\n").unwrap();
        std::fs::create_dir_all(common.join("objects")).unwrap();
        std::fs::create_dir_all(common.join("refs")).unwrap();
        let repo = GitRepo::seat_record(&wt, &verified(&common));
        let known = known_from_repo(&repo).expect("seat record names its folder");
        let prepared = confined_or_direct_with(
            &wt,
            ["status"].iter().map(OsString::from).collect(),
            &BTreeMap::new(),
            Some(&known),
            false,
            None,
            true,
        )
        .unwrap();
        assert!(prepared.confined, "seat worktree is confined");
        for absent in ["config.worktree", "commondir", "gitdir", "hooks", "info"] {
            assert!(
                !common.join(absent).exists(),
                "{absent} must be left absent in common folder"
            );
        }
        assert!(
            has_bind(&prepared, "--ro-bind", &common.join("config")),
            "existing config rides read-only: {:?}",
            prepared.args
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Class 1 at its call site: a fill `fetch` from a `file://` source
    /// is confined by its subcommand alone. No word scan can catch that
    /// spelling (it is not an absolute path), so without the subcommand
    /// rule the fetch takes the neutral filling way instead.
    #[test]
    fn fill_fetch_file_url_source_confined_by_subcommand() {
        let base = folder("fileurl");
        let fresh = base.join("fresh");
        std::fs::create_dir_all(&fresh).unwrap();
        let _guard = filling(&fresh).unwrap();
        std::fs::create_dir_all(fresh.join(".git")).unwrap();
        let data = base.join("data");
        std::fs::create_dir_all(data.join("seats").join("a")).unwrap();
        std::fs::write(data.join(DATA_STORE_FILE), "store\n").unwrap();
        let tricky = data.join("seats").join("a");
        let source = format!("file://{}", tricky.display());
        let head = "0".repeat(40);
        let args = ["fetch", "--quiet", "--no-tags", "--", &source, &head];
        let prepared = repo_direct_with(true, &fresh, &args).unwrap();
        assert!(
            prepared.confined,
            "file:// fetch is confined: {:?}",
            prepared.args
        );
        assert!(
            !took_neutral(&prepared),
            "file:// fetch never takes neutral: {:?}",
            prepared.args
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A confined fetch from a linked worktree binds the worktree's admin
    /// folder and common folder read-only, so confined git reads what
    /// host git would.
    #[test]
    fn confined_fetch_binds_a_linked_sources_admin_and_common() {
        let base = folder("linkedbind");
        let (_main, common, wt) = seat_fixture(&base);
        std::fs::write(common.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::create_dir_all(common.join("objects")).unwrap();
        std::fs::create_dir_all(common.join("refs")).unwrap();
        let fresh = base.join("fresh");
        std::fs::create_dir_all(&fresh).unwrap();
        let _guard = filling(&fresh).unwrap();
        std::fs::create_dir_all(fresh.join(".git")).unwrap();
        let source = wt.to_str().unwrap().to_owned();
        let head = "0".repeat(40);
        let prepared =
            repo_direct_with(true, &fresh, &["fetch", "--quiet", "--", &source, &head]).unwrap();
        assert!(prepared.confined, "fetch is confined");
        let admin = common.join("worktrees").join("wt");
        for (flag, path) in [
            ("--ro-bind", wt.as_path()),
            ("--ro-bind", admin.as_path()),
            ("--ro-bind", common.as_path()),
        ] {
            assert!(
                has_bind(&prepared, flag, path),
                "{flag} {}: {:?}",
                path.display(),
                prepared.args
            );
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A source's named git folder rides along when it is
    /// repository-shaped (a submodule's git folder, a linked `.git`'s
    /// target); a plain `.git` folder, a bare repository or garbage
    /// adds nothing.
    #[test]
    fn source_git_dirs_cover_submodule_and_link_shapes() {
        let base = folder("sourcedirs");
        let shaped = |dir: &Path| {
            std::fs::write(dir.join("HEAD"), "ref: refs/heads/main\n").unwrap();
            std::fs::create_dir_all(dir.join("objects")).unwrap();
            std::fs::create_dir_all(dir.join("refs")).unwrap();
        };
        // A submodule: a `.git` file without a back link, naming a
        // repository-shaped folder.
        let gitdir = base.join("super/.git/modules/sub");
        std::fs::create_dir_all(&gitdir).unwrap();
        shaped(&gitdir);
        let sub = base.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join(".git"), format!("gitdir: {}\n", gitdir.display())).unwrap();
        assert_eq!(
            source_git_dirs(&sub),
            vec![gitdir.canonicalize().unwrap()],
            "submodule git folder"
        );
        // A linked `.git`: the target when repository-shaped.
        #[cfg(unix)]
        {
            let target = base.join("elsewhere");
            std::fs::create_dir_all(&target).unwrap();
            shaped(&target);
            let linked = base.join("linked");
            std::fs::create_dir_all(&linked).unwrap();
            std::os::unix::fs::symlink(&target, linked.join(".git")).unwrap();
            assert_eq!(
                source_git_dirs(&linked),
                vec![target.canonicalize().unwrap()],
                "linked .git target"
            );
        }
        // Garbage: a pointer nowhere, a plain folder, a bare repository.
        let nowhere = base.join("nowhere");
        std::fs::create_dir_all(&nowhere).unwrap();
        std::fs::write(nowhere.join(".git"), "gitdir: /nonexistent-wefton-xyz\n").unwrap();
        assert!(source_git_dirs(&nowhere).is_empty(), "pointer nowhere");
        let plain = base.join("plain");
        std::fs::create_dir_all(plain.join(".git")).unwrap();
        assert!(source_git_dirs(&plain).is_empty(), "plain .git folder");
        let bare = base.join("bare");
        std::fs::create_dir_all(&bare).unwrap();
        shaped(&bare);
        assert!(source_git_dirs(&bare).is_empty(), "bare repository");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// End to end with a real sandbox: a fill `fetch` from a source
    /// path that holds `=` runs confined and reads its source there.
    /// Skipped where no sandbox starts.
    #[test]
    fn fill_fetch_with_equals_source_runs_confined() {
        if !sandboxed() {
            eprintln!("SKIP: bubblewrap unusable on this machine");
            return;
        }
        if !Path::new("/usr/bin/git").is_file() {
            eprintln!("SKIP: no /usr/bin/git on this machine");
            return;
        }
        let base = folder("fillfetchrun");
        let data = base.join("data");
        let src = data.join("we=ird").join("seat");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(data.join(DATA_STORE_FILE), "store\n").unwrap();
        let fixture = |dir: &Path, args: &[&str]| {
            let output = std::process::Command::new("git")
                .args(args)
                .current_dir(dir)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .output()
                .unwrap();
            assert!(output.status.success(), "git {args:?} failed");
            String::from_utf8(output.stdout).unwrap().trim().to_owned()
        };
        fixture(&src, &["init", "-q", "-b", "main"]);
        fixture(&src, &["config", "user.name", "t"]);
        fixture(&src, &["config", "user.email", "t@e.i"]);
        fixture(&src, &["config", "commit.gpgsign", "false"]);
        std::fs::write(src.join("file.txt"), "fetch me\n").unwrap();
        fixture(&src, &["add", "file.txt"]);
        fixture(&src, &["commit", "-qm", "src"]);
        let sha = fixture(&src, &["rev-parse", "HEAD"]);
        let fresh = base.join("fresh");
        std::fs::create_dir_all(&fresh).unwrap();
        let _guard = filling(&fresh).unwrap();
        let repo = GitRepo::wefton_made();
        // Bound run of a prepared command: only this child is ended.
        let run = |prepared: HostGit| {
            let mut child = prepared
                .command(&fresh)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            let start = std::time::Instant::now();
            loop {
                match child.try_wait().unwrap() {
                    Some(_) => return child.wait_with_output().unwrap(),
                    None => {
                        if start.elapsed() > std::time::Duration::from_secs(60) {
                            let _ = child.kill();
                            let _ = child.wait();
                            panic!("prepared git did not finish within 60s");
                        }
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                }
            }
        };
        let output = run(host_git(
            &fresh,
            ["init", "--quiet", "--template="],
            &BTreeMap::new(),
            &repo,
        )
        .unwrap());
        assert!(output.status.success(), "init failed");
        let fetch = host_git(
            &fresh,
            [
                "fetch",
                "--quiet",
                "--no-tags",
                "--",
                src.to_str().unwrap(),
                &sha,
            ],
            &BTreeMap::new(),
            &repo,
        )
        .unwrap();
        assert!(fetch.confined, "fetch is confined: {:?}", fetch.args);
        let output = run(fetch);
        assert!(
            output.status.success(),
            "confined fetch failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let output =
            run(host_git(&fresh, ["rev-parse", "FETCH_HEAD"], &BTreeMap::new(), &repo).unwrap());
        let _ = std::fs::remove_dir_all(&base);
        assert!(output.status.success(), "rev-parse failed");
        assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), sha);
    }

    /// The remote-reading family takes the sandbox whenever one
    /// starts, decided by the subcommand alone — even for a source
    /// outside every data folder. Without a sandbox the word scan
    /// still governs, so a fill from outside the data folders keeps
    /// the neutral way there.
    #[test]
    fn remote_reading_family_is_confined_with_a_sandbox() {
        let base = folder("remotefamily");
        let fresh = base.join("fresh");
        std::fs::create_dir_all(&fresh).unwrap();
        let _guard = filling(&fresh).unwrap();
        std::fs::create_dir_all(fresh.join(".git")).unwrap();
        let src = base.join("src");
        std::fs::create_dir_all(&src).unwrap();
        let source = src.to_str().unwrap().to_owned();
        let head = "0".repeat(40);
        for args in [
            vec!["fetch", "--quiet", "--", source.as_str(), head.as_str()],
            vec!["clone", "--no-checkout", "--", source.as_str(), "."],
            vec!["pull", "--ff-only", source.as_str()],
            vec!["ls-remote", source.as_str(), "HEAD"],
        ] {
            let prepared = repo_direct_with(true, &fresh, &args).unwrap();
            assert!(
                prepared.confined,
                "{args:?} is confined: {:?}",
                prepared.args
            );
            let prepared = repo_direct_with(false, &fresh, &args).unwrap();
            assert!(
                took_neutral(&prepared),
                "{args:?} stays neutral without a sandbox: {:?}",
                prepared.args
            );
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Both direct word builders carry the whole shared neuter list.
    #[test]
    fn neutral_and_neuter_words_carry_the_shared_list() {
        use wefton_execution_ports::process::DIRECT_GIT_NEUTER_SETTINGS;
        let words = neutered(&["fetch"]);
        let prepared = neutral(vec!["fetch".into()], &BTreeMap::new());
        let neutral_words: Vec<String> = prepared
            .args
            .iter()
            .map(|word| word.to_string_lossy().into_owned())
            .collect();
        for setting in DIRECT_GIT_NEUTER_SETTINGS {
            assert!(
                words
                    .windows(2)
                    .any(|pair| pair[0] == "-c" && pair[1] == *setting),
                "neuter_words: {setting}: {words:?}"
            );
            assert!(
                neutral_words
                    .windows(2)
                    .any(|pair| pair[0] == "-c" && pair[1] == *setting),
                "neutral: {setting}: {neutral_words:?}"
            );
        }
        // The caller's own settings come first, so the shared list has
        // the last word.
        let prepared = neutral(
            vec!["-c".into(), "core.pager=less".into(), "log".into()],
            &BTreeMap::new(),
        );
        let words: Vec<String> = prepared
            .args
            .iter()
            .map(|word| word.to_string_lossy().into_owned())
            .collect();
        let caller = words
            .iter()
            .position(|word| word == "core.pager=less")
            .unwrap();
        let shared = words
            .iter()
            .position(|word| word == "core.pager=cat")
            .unwrap();
        assert!(caller < shared, "{words:?}");
        assert!(words.contains(&"--no-ext-diff".to_string()), "{words:?}");
        assert!(words.contains(&"--no-textconv".to_string()), "{words:?}");
        // A flag-only word keeps working through the neutral way too:
        // the settings stand first, no pager flag is added.
        let prepared = neutral(vec!["--version".into()], &BTreeMap::new());
        let words: Vec<String> = prepared
            .args
            .iter()
            .map(|word| word.to_string_lossy().into_owned())
            .collect();
        assert!(!words.contains(&"--no-pager".to_string()), "{words:?}");
        assert_eq!(words.last().unwrap(), "--version");
        assert_eq!(words[0], "-c");
    }

    /// A scratch folder beside the worktree, outside the test's temp
    /// folder: removed by the caller.
    fn outside_temp(name: &str) -> PathBuf {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(3)
            .unwrap()
            .to_path_buf();
        let dir = root.join(format!("hostgitfix-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("repo/.git")).unwrap();
        dir.canonicalize().unwrap()
    }

    fn repo_direct_with(usable: bool, cwd: &Path, args: &[&str]) -> io::Result<HostGit> {
        confined_or_direct_with(
            cwd,
            args.iter().map(OsString::from).collect(),
            &BTreeMap::new(),
            None,
            false,
            None,
            usable,
        )
    }

    /// Without a sandbox a repository command is refused with the one
    /// sentence naming bubblewrap and the repair.
    #[test]
    fn no_sandbox_refuses_a_repository_command() {
        let outside = outside_temp("refused");
        let repo = outside.join("repo");
        let error = repo_direct_with(false, &repo, &["status"]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        let refusal = error.to_string();
        for text in [
            "cannot run git in",
            "bubblewrap",
            "sudo apt update && sudo apt install bubblewrap",
            "AppArmor",
            "wefton setup",
        ] {
            assert!(refusal.contains(text), "{text}: {refusal}");
        }
        std::fs::remove_dir_all(outside).unwrap();
    }

    /// Test builds keep the direct way below cargo's per-test-target
    /// scratch folder too, so fixtures addressed through
    /// `CARGO_TARGET_TMPDIR` run where bubblewrap cannot start.
    #[test]
    fn no_sandbox_keeps_the_test_door_below_target_tmp() {
        let Some(tmp) = option_env!("CARGO_TARGET_TMPDIR") else {
            eprintln!("SKIP: no CARGO_TARGET_TMPDIR at compile time");
            return;
        };
        let base = Path::new(tmp).join(format!("hostgitfix-doortarget-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("repo/.git")).unwrap();
        let prepared = repo_direct_with(false, &base.join("repo"), &["status"]).unwrap();
        assert_neutered_direct(&prepared);
        std::fs::remove_dir_all(base).unwrap();
    }

    /// Test builds keep the direct way below the test's own temporary
    /// folder, so the suite runs where bubblewrap cannot start.
    #[test]
    fn no_sandbox_keeps_the_test_door_below_temp() {
        let base = folder("doortemp");
        std::fs::create_dir_all(base.join("repo/.git")).unwrap();
        let repo = base.join("repo");
        let prepared = repo_direct_with(false, &repo, &["status"]).unwrap();
        assert_neutered_direct(&prepared);
        let words: Vec<String> = prepared
            .args
            .iter()
            .map(|word| word.to_string_lossy().into_owned())
            .collect();
        assert!(words.contains(&"--no-pager".to_string()), "{words:?}");
        assert!(words.contains(&"diff.external=".to_string()), "{words:?}");
        std::fs::remove_dir_all(base).unwrap();
    }

    /// Commands that read no repository, and a folder only wefton has
    /// just written, stay direct without a sandbox.
    #[test]
    fn no_sandbox_keeps_repository_free_commands_direct() {
        // A global setting read: untouched, as before.
        let prepared = repo_direct_with(
            false,
            Path::new("/"),
            &["config", "--global", "--get", "user.name"],
        )
        .unwrap();
        assert!(!prepared.confined);
        assert_eq!(prepared.program, "git");
        let words: Vec<String> = prepared
            .args
            .iter()
            .map(|word| word.to_string_lossy().into_owned())
            .collect();
        assert_eq!(words, vec!["config", "--global", "--get", "user.name"]);
        // A folder only wefton fills: the neutral direct way, once
        // it holds a repository.
        let base = folder("doorfill");
        let fresh = base.join("fresh");
        std::fs::create_dir_all(&fresh).unwrap();
        let _guard = filling(&fresh).unwrap();
        std::fs::create_dir_all(fresh.join(".git")).unwrap();
        let prepared = repo_direct_with(false, &fresh, &["status"]).unwrap();
        assert!(!prepared.confined);
        assert_eq!(prepared.env["GIT_CONFIG_GLOBAL"], "/dev/null");
        let words: Vec<String> = prepared
            .args
            .iter()
            .map(|word| word.to_string_lossy().into_owned())
            .collect();
        assert!(
            words.contains(&"core.hooksPath=/dev/null".to_string()),
            "{words:?}"
        );
        std::fs::remove_dir_all(base).unwrap();
    }
}

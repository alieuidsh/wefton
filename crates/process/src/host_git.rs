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

#[cfg(target_os = "linux")]
mod arguments;
mod command;
mod direct;
#[cfg(target_os = "linux")]
mod environment;
#[cfg(target_os = "linux")]
mod mounts;
#[cfg(target_os = "linux")]
mod program;
#[cfg(target_os = "linux")]
mod repository;
#[cfg(target_os = "linux")]
mod seat;
#[cfg(target_os = "linux")]
mod workspace;

#[cfg(target_os = "linux")]
use arguments::*;
#[cfg(target_os = "linux")]
use command::FILLING;
#[cfg(not(target_os = "linux"))]
use command::non_linux_repo_admins;
pub use command::{Filling, HostGit, filling};
pub(crate) use direct::*;
#[cfg(target_os = "linux")]
use environment::*;
#[cfg(target_os = "linux")]
pub(crate) use mounts::*;
#[cfg(target_os = "linux")]
pub use program::bubblewrap_usable;
#[cfg(target_os = "linux")]
use program::{SYSTEM_GIT, resolve_caller_git};
#[cfg(target_os = "linux")]
use repository::{ceiling_below, is_bare_root, lexical, repository_root, source_git_dirs};
#[cfg(target_os = "linux")]
pub use repository::{known_git_folder, person_repo_root, repo_pointer_line};
#[cfg(target_os = "linux")]
use seat::*;

pub use wefton_foundation::data_folder::DATA_STORE_FILE;

/// Executable name used for both PATH diagnostics and host Git resolution.
pub const GIT_PROGRAM: &str = "git";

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

#[cfg(all(test, target_os = "linux"))]
mod test_fixtures;

#[cfg(all(test, target_os = "linux"))]
mod test_support {
    pub(super) use super::test_fixtures::*;
    use super::*;

    pub(super) fn folder(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("wefton-hostgit-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.canonicalize().unwrap()
    }

    /// Whether this machine can sandbox: tests pin confinement where it
    /// can, the neutered direct fallback where it cannot. Loud when the
    /// sandbox host requires the real thing.
    pub(super) fn sandboxed() -> bool {
        let usable = bubblewrap_usable();
        assert!(
            usable || std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_none(),
            "bwrap required but unusable on this machine"
        );
        usable
    }

    /// The direct fallback carries the neutering words, not binds.
    pub(super) fn assert_neutered_direct(prepared: &HostGit) {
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
}

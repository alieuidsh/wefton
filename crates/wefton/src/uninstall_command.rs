//! Linux uninstall. The only candidates are the executable named in its
//! prefix's install.sh record and the exact login unit for this executable.
//! The record stays put, so a fresh preview can finish an interrupted run.

use rustix::fs::{self, AtFlags, Mode, OFlags, ResolveFlags};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;
use wefton_cli::cli_output::ExitCode;
use wefton_cli::ui_text::pick;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_foundation::next_command::{PrintedCommand, line_break_notice, quote_posix};
use wefton_foundation::sha256_hex;
use wefton_process::runner_unit;

/// Written by install.sh: the digest and the path of the program it installed.
pub(crate) const RECORD: &str = "share/wefton/installed";
pub(crate) const RECORD_MAX_BYTES: u64 = 64 * 1024;

fn refusal(reason: &str, message: String) -> WeftonError {
    WeftonError {
        code: ErrorCode::Forbidden,
        message,
        details: [("reason".to_owned(), JsonValue::String(reason.into()))].into(),
    }
}

/// The install prefix of a program at `<prefix>/bin/<name>`.
pub(crate) fn prefix_of(exe: &Path) -> Option<&Path> {
    let bin = exe.parent()?;
    (bin.file_name()? == "bin").then(|| bin.parent())?
}

pub(crate) fn matching_install_entry(
    text: &str,
    exe: &Path,
    actual_digest: &str,
) -> Option<(String, PathBuf)> {
    for line in text.lines() {
        let Some((digest, path)) = line.split_once("  ") else {
            continue;
        };
        let path = PathBuf::from(path);
        if path.as_os_str() == exe.as_os_str() && digest == actual_digest {
            return Some((digest.to_owned(), path));
        }
    }
    None
}

/// The parent and the checked entry stay open until the last unlink.
/// O_PATH lets us read the symlink itself through its descriptor.
struct Entry {
    path: PathBuf,
    parent: File,
    file: File,
    stat: std::fs::Metadata,
}

impl Entry {
    fn open(path: &Path, link: bool) -> io::Result<Self> {
        if !path.is_absolute()
            || path.file_name().is_none()
            || path
                .components()
                .any(|c| c == std::path::Component::ParentDir)
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let parent = File::from(fs::openat2(
            fs::CWD,
            path.parent().unwrap(),
            OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS,
        )?);
        // Refuse devices and pipes before attempting a read open. Recheck
        // the type and identity on the descriptor that supplies the bytes.
        let name = path.file_name().unwrap();
        let before = fs::statat(&parent, name, AtFlags::SYMLINK_NOFOLLOW)?;
        if before.st_uid != rustix::process::geteuid().as_raw()
            || (!link && fs::FileType::from_raw_mode(before.st_mode) != fs::FileType::RegularFile)
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let flags = if link {
            OFlags::PATH
        } else {
            OFlags::RDONLY | OFlags::NOATIME | OFlags::NONBLOCK
        };
        let file = File::from(fs::openat2(
            &parent,
            name,
            flags | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::NO_XDEV,
        )?);
        let stat = file.metadata()?;
        let correct_type = if link {
            stat.is_symlink()
        } else {
            stat.is_file()
        };
        if (stat.dev(), stat.ino()) != (before.st_dev, before.st_ino)
            || stat.uid() != rustix::process::geteuid().as_raw()
            || stat.nlink() != 1
            || !correct_type
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(Self {
            path: path.to_owned(),
            parent,
            file,
            stat,
        })
    }

    fn read(&self, limit: u64) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        (&self.file).take(limit + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > limit {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(bytes)
    }

    fn verify(&self) -> io::Result<()> {
        let parent = self.parent.metadata()?;
        let current = self.path.parent().unwrap().metadata()?;
        let at = fs::statat(
            &self.parent,
            self.path.file_name().unwrap(),
            AtFlags::SYMLINK_NOFOLLOW,
        )?;
        if (parent.dev(), parent.ino()) != (current.dev(), current.ino())
            || (at.st_dev, at.st_ino) != (self.stat.dev(), self.stat.ino())
            || at.st_ctime != self.stat.ctime()
            || i128::from(at.st_ctime_nsec) != i128::from(self.stat.ctime_nsec())
        {
            return Err(io::Error::other("file changed / 檔案已變更"));
        }
        Ok(())
    }

    fn preflight(&self) -> io::Result<()> {
        self.verify()?;
        fs::accessat(
            &self.parent,
            ".",
            fs::Access::WRITE_OK | fs::Access::EXEC_OK,
            AtFlags::EACCESS,
        )?;
        Ok(())
    }

    fn unlink(&self) -> io::Result<()> {
        self.verify()?;
        fs::unlinkat(
            &self.parent,
            self.path.file_name().unwrap(),
            AtFlags::empty(),
        )?;
        self.parent.sync_all()
    }
}

#[derive(Default)]
struct Plan {
    remove: Vec<(&'static str, Entry)>,
    left: Vec<(PathBuf, &'static str, &'static str)>,
    record: Option<Entry>,
}

impl Plan {
    fn id(&self) -> String {
        let mut text = String::new();
        for (kind, item) in &self.remove {
            let stat = &item.stat;
            text.push_str(&format!(
                "{}\0{}\0{}:{}:{}:{}\n",
                kind,
                item.path.display(),
                stat.dev(),
                stat.ino(),
                stat.ctime(),
                stat.ctime_nsec()
            ));
        }
        sha256_hex(text.as_bytes())[..16].to_owned()
    }

    fn resume(&mut self, exe: &Path, data: &Path) -> io::Result<()> {
        let Some((unit, link)) = runner_unit::resume_paths_for_uninstall(data)
            .map_err(|error| io::Error::other(error.message))?
        else {
            return Ok(());
        };
        let service = Entry::open(&unit, false);
        let wants = Entry::open(&link, true);
        let absent = |entry: &io::Result<Entry>| matches!(entry, Err(e) if e.kind() == io::ErrorKind::NotFound);
        if absent(&service) && absent(&wants) {
            return Ok(());
        }
        for (path, candidate) in [(&unit, &service), (&link, &wants)] {
            if let Err(err) = candidate
                && !matches!(
                    err.kind(),
                    io::ErrorKind::InvalidData | io::ErrorKind::NotFound
                )
            {
                return Err(io::Error::new(
                    err.kind(),
                    format!("{}: {err}", path.display()),
                ));
            }
        }
        // Remove the link first. A matching unit without a link is the
        // state after interruption. A link alone cannot prove whose it is.
        let owned = if !unit.starts_with(data)
            && !link.starts_with(data)
            && let Ok(entry) = &service
            && let Ok(expected) = runner_unit::resume_unit_content(exe, data)
            && entry.stat.len() == expected.len() as u64
        {
            entry.read(expected.len() as u64)? == expected.as_bytes()
        } else {
            false
        };
        let matching = if owned && let Ok(entry) = &wants {
            fs::readlinkat(&entry.file, "", Vec::new())?.as_bytes()
                == unit.as_os_str().as_encoded_bytes()
        } else {
            false
        };
        if owned && (matching || absent(&wants)) {
            if let Ok(entry) = wants {
                self.remove.push(("resume_unit_link", entry));
            }
            if let Ok(entry) = service {
                self.remove.push(("resume_unit", entry));
            }
        } else {
            for (path, entry) in [(unit, service), (link, wants)] {
                if !absent(&entry) {
                    self.left.push((
                        path,
                        "autostart does not match this installation",
                        "自動啟動設定與此安裝不符",
                    ));
                }
            }
        }
        Ok(())
    }

    fn program(&mut self, exe: &Path, data: &Path) -> io::Result<()> {
        if exe.file_name().is_some_and(|name| name == "wefton")
            && let Some(prefix) = prefix_of(exe)
            && !exe.starts_with(data)
            && let Ok(record) = Entry::open(&prefix.join(RECORD), false)
        {
            // install.sh holds this exact directory while replacing either file.
            fs::flock(&record.parent, fs::FlockOperation::NonBlockingLockExclusive)?;
            record.verify()?;
            if let Ok(bytes) = record.read(RECORD_MAX_BYTES)
                && let Ok(text) = std::str::from_utf8(&bytes)
                && let Ok(mut program) = Entry::open(exe, false)
                && let Ok(running) = std::fs::metadata("/proc/self/exe")
                && (program.stat.dev(), program.stat.ino()) == (running.dev(), running.ino())
                && let Some(digest) = crate::update_command::hash_file(
                    &mut program.file,
                    crate::update_command::PROGRAM_LIMIT,
                )?
                && matching_install_entry(text, exe, &digest).is_some()
            {
                self.record = Some(record);
                self.remove.push(("program", program));
                return Ok(());
            }
        }
        self.left.push((
            exe.to_owned(),
            "not recorded by install.sh, or changed since",
            "install.sh 未記錄此程式，或程式在安裝後已變更",
        ));
        Ok(())
    }
}

const PROC_READ_CAP: u64 = 1024 * 1024;
const POINTER_READ_CAP: u64 = 64 * 1024;
const PROC_LIST_CAP: usize = 65_536;

fn read_capped(path: &Path, cap: u64) -> Option<Vec<u8>> {
    let file = File::from(
        fs::open(
            path,
            OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .ok()?,
    );
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut buf = Vec::new();
    file.take(cap).read_to_end(&mut buf).ok()?;
    Some(buf)
}

fn env_value(environment: &[u8], key: &[u8]) -> Option<String> {
    environment.split(|byte| *byte == 0).find_map(|entry| {
        let value = entry.strip_prefix(key)?.strip_prefix(b"=")?;
        if value.is_empty() {
            None
        } else {
            Some(String::from_utf8_lossy(value).into_owned())
        }
    })
}

fn flag_data_dir(args: &[String]) -> Option<PathBuf> {
    let mut words = args.iter();
    while let Some(word) = words.next() {
        if word == "--data-dir" {
            return words.next().map(PathBuf::from);
        }
        if let Some(path) = word.strip_prefix("--data-dir=") {
            return Some(PathBuf::from(path));
        }
    }
    None
}

fn absolute(cwd: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    }
}

fn pointer_data_dir(environment: &[u8]) -> Option<PathBuf> {
    let config = env_value(environment, b"XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            env_value(environment, b"HOME").map(|home| PathBuf::from(home).join(".config"))
        })?;
    let bytes = read_capped(&config.join("wefton").join("config.json"), POINTER_READ_CAP)?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    value
        .get("dataDir")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

fn default_data_of(environment: &[u8]) -> Option<PathBuf> {
    if let Some(xdg) = env_value(environment, b"XDG_DATA_HOME") {
        return Some(PathBuf::from(xdg).join("wefton"));
    }
    env_value(environment, b"HOME").map(|home| PathBuf::from(home).join(".local/share/wefton"))
}

/// The data folder a process with these arguments, environment and working folder uses.
/// `None` when that folder cannot be told from this process.
fn process_data_dir(args: &[String], environment: &[u8], cwd: &Path) -> Option<PathBuf> {
    if let Some(flag) = flag_data_dir(args).filter(|p| !p.as_os_str().is_empty()) {
        return Some(absolute(cwd, &flag));
    }
    if let Some(path) = env_value(environment, b"WEFTON_DATA_DIR") {
        return Some(absolute(cwd, Path::new(&path)));
    }
    if let Some(path) = pointer_data_dir(environment) {
        return Some(path);
    }
    default_data_of(environment)
}

/// Processes as `(pid, command line)`.
type FoundProcesses = Vec<(u32, String)>;

/// How an untellable wefton is looked at again: every step, for at most the
/// budget in all. A short command of another installation is gone by the second
/// look; only what stays untellable for the whole budget refuses.
const SETTLE_BUDGET: Duration = Duration::from_secs(2);
const SETTLE_STEP: Duration = Duration::from_millis(50);

/// What uninstall needs to know about one process: its arguments (is it a
/// wefton, what data folder does it use), its environment and working folder,
/// whether it is already ending, and its mount and user namespaces
/// (`None` when either link cannot be read).
#[derive(Debug, Clone)]
struct ProcSnapshot {
    args: Vec<String>,
    environment: Vec<u8>,
    cwd: PathBuf,
    state: char,
    namespaces: Option<Namespaces>,
}

/// The mount and user namespaces of one process, each as its
/// `/proc/<pid>/ns/<name>` link reads (for example `mnt:[4026531840]`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Namespaces {
    mnt: String,
    user: String,
}

/// The namespaces of the process behind a `/proc/<pid>` folder, or of this
/// run itself behind `/proc/self`. `None` when either link cannot be read.
fn namespaces_of(dir: &Path) -> Option<Namespaces> {
    let mnt = std::fs::read_link(dir.join("ns/mnt"))
        .ok()?
        .to_string_lossy()
        .into_owned();
    let user = std::fs::read_link(dir.join("ns/user"))
        .ok()?
        .to_string_lossy()
        .into_owned();
    Some(Namespaces { mnt, user })
}

/// Reads processes. The live reader looks at `/proc`; tests stand in scripted
/// answers, so they need no waiting and no timing.
trait ProcReader {
    fn pids(&mut self) -> Vec<u32>;
    fn snapshot(&mut self, pid: u32) -> Option<ProcSnapshot>;
}

struct LiveProc;

impl ProcReader for LiveProc {
    fn pids(&mut self) -> Vec<u32> {
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return Vec::new();
        };
        entries
            .flatten()
            .take(PROC_LIST_CAP)
            .filter_map(|entry| {
                entry
                    .file_name()
                    .to_str()
                    .and_then(|n| n.parse::<u32>().ok())
            })
            .collect()
    }

    fn snapshot(&mut self, pid: u32) -> Option<ProcSnapshot> {
        let dir = PathBuf::from(format!("/proc/{pid}"));
        let raw = read_capped(&dir.join("cmdline"), PROC_READ_CAP)?;
        let args: Vec<String> = raw
            .split(|b| *b == 0)
            .filter(|a| !a.is_empty())
            .map(|a| String::from_utf8_lossy(a).into_owned())
            .collect();
        if !is_wefton(&args) {
            return None;
        }
        let environment = read_capped(&dir.join("environ"), PROC_READ_CAP).unwrap_or_default();
        let cwd = std::fs::read_link(dir.join("cwd")).unwrap_or_default();
        let namespaces = namespaces_of(&dir);
        Some(ProcSnapshot {
            args,
            environment,
            cwd,
            state: proc_state(&dir),
            namespaces,
        })
    }
}

/// Zombies and dead tasks no longer use the folder. An unreadable state
/// does not excuse a process from the activity check.
fn proc_state(dir: &Path) -> char {
    let raw = read_capped(&dir.join("stat"), PROC_READ_CAP).unwrap_or_default();
    String::from_utf8_lossy(&raw)
        .rsplit_once(')')
        .and_then(|(_, after)| after.trim_start().chars().next())
        .unwrap_or('?')
}

fn is_wefton(args: &[String]) -> bool {
    args.first()
        .and_then(|first| Path::new(first).file_name())
        .is_some_and(|name| name == "wefton")
}

/// A wefton that runs as a guest inside another sandbox: its mount
/// namespace AND its user namespace both differ from the namespaces of
/// this uninstall run itself. A guest has no data folder of its own: it
/// speaks to the host over its channel, and the host process that serves
/// it is in the list by itself and is judged there. So a guest is never
/// judged and never refuses, whatever else its environment names. The
/// seat variable decides nothing: a real wefton of the person, started
/// from an agent's shell or with a copied environment, shares our
/// namespaces and is judged as before. Either side unreadable means not
/// a guest: that process stays on the judged path.
fn is_guest(theirs: Option<&Namespaces>, ours: Option<&Namespaces>) -> bool {
    match (theirs, ours) {
        (Some(theirs), Some(ours)) => theirs.mnt != ours.mnt && theirs.user != ours.user,
        _ => false,
    }
}

/// Recheck all unknown processes together. No one process can use up
/// everybody else's waiting time. Carry only IDs into the next round,
/// judging the current occupant of each ID afresh, even after PID reuse.
fn running_with(
    reader: &mut impl ProcReader,
    data: &Path,
    ours: Option<&Namespaces>,
    budget: Duration,
    step: Duration,
) -> (FoundProcesses, FoundProcesses) {
    let mut found = Vec::new();
    let real = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let data = real(data);
    let mut pids = reader.pids();
    let deadline = std::time::Instant::now() + budget;
    loop {
        let mut unknown = Vec::new();
        for pid in pids {
            if pid <= 1 || pid == std::process::id() {
                continue;
            }
            let Some(now) = reader.snapshot(pid) else {
                continue;
            };
            if matches!(now.state, 'Z' | 'X')
                || !is_wefton(&now.args)
                || is_guest(now.namespaces.as_ref(), ours)
            {
                continue;
            }
            match process_data_dir(&now.args, &now.environment, &now.cwd) {
                None => unknown.push((pid, now.args.join(" "))),
                Some(path) if real(&path) == data => found.push((pid, now.args.join(" "))),
                Some(_) => {}
            }
        }
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if unknown.is_empty() || remaining.is_zero() {
            return (found, unknown);
        }
        pids = unknown.into_iter().map(|(pid, _)| pid).collect();
        std::thread::sleep(step.min(remaining));
    }
}

/// Other wefton processes using this data folder, plus the ones whose folder
/// cannot be told (they count as in use too), matched by each process's own
/// arguments, environment and working folder.
fn running(data: &Path) -> (FoundProcesses, FoundProcesses) {
    // Ours: the namespaces of this uninstall run itself, read once. When
    // even those cannot be read, nothing is a guest and all are judged.
    let ours = namespaces_of(Path::new("/proc/self"));
    running_with(
        &mut LiveProc,
        data,
        ours.as_ref(),
        SETTLE_BUDGET,
        SETTLE_STEP,
    )
}

/// The project of a `wefton runner …` process.
fn runner_project(line: &str) -> Option<&str> {
    let mut words = line.split(' ');
    words.find(|word| *word == "runner")?;
    words.find(|word| *word == "--project")?;
    words.next()
}

fn in_use(en: &str, zh: &str, processes: &[(u32, String)]) -> WeftonError {
    let list = processes
        .iter()
        .map(|(pid, line)| format!("{pid}: {line}"))
        .collect::<Vec<_>>()
        .join("; ");
    refusal(
        "uninstall_in_use",
        format!("wefton is still running; {en} / wefton 仍在執行；{zh}: {list}"),
    )
}

/// Refusal for weftons whose folder cannot be told: they count as in use.
fn unknown_in_use(unknown: &[(u32, String)]) -> WeftonError {
    in_use(
        "the data folder of the listed processes cannot be told; end them and run again",
        "無法判斷列出程序的資料目錄；請結束它們後重試",
        unknown,
    )
}

fn io_failure(error: std::io::Error) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: format!("uninstall: {error}"),
        details: Default::default(),
    }
}

fn check_idle(data: &Path) -> Result<(), WeftonError> {
    let (runners, unknown) = running(data);
    if !unknown.is_empty() {
        return Err(unknown_in_use(&unknown));
    }
    if !runners.is_empty() {
        let stops: Vec<String> = runners
            .iter()
            .filter_map(|(_, line)| runner_project(line))
            .map(|project| {
                format!(
                    "`{}`",
                    wefton_foundation::next_command::PrintedCommand::wefton(&["runner", "stop"])
                        .flag("project", project)
                )
            })
            .collect();
        return Err(if stops.is_empty() {
            in_use("end the listed processes", "請結束列出的程序", &runners)
        } else {
            let commands = stops.join(", ");
            in_use(
                &format!("stop it with {commands} and end any other listed process"),
                &format!("請用 {commands} 停止，並結束列出的其他程序"),
                &runners,
            )
        });
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn hold_whole(
    data: &Path,
    command: &str,
) -> Result<Option<wefton_host_state::run_locks::RunLock>, WeftonError> {
    use wefton_host_state::run_locks::{TakeError, hold_existing_leases};
    match hold_existing_leases(data) {
        Ok(held) => Ok(held),
        Err(TakeError::Busy) => Err(wefton_host_state::run_locks::data_busy_sentence(command)),
        Err(TakeError::Unsupported) => Err(
            wefton_host_state::run_locks::lock_unsupported_sentence(command),
        ),
        Err(TakeError::Io(_)) => Err(refusal(
            "uninstall_lock_unavailable",
            "the install lock is unavailable; nothing was removed / 安裝鎖定無法使用；未移除任何項目"
                .into(),
        )),
    }
}

pub(crate) fn run(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let (mut yes, mut json, mut plan_id) = (false, false, None);
    let mut args = argv.iter().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--yes" => yes = true,
            "--json" => json = true,
            "--plan" => plan_id = args.next().cloned(),
            "--data-dir" => {
                args.next();
            }
            other if other.starts_with("--data-dir=") => {}
            other => {
                return Err(WeftonError {
                    code: ErrorCode::InvalidInput,
                    message: format!("unknown argument {other} / 未知參數 {other}"),
                    details: [("reason".to_owned(), JsonValue::String("usage_error".into()))]
                        .into(),
                });
            }
        }
    }
    let data = if context.data_dir.as_os_str().is_empty() {
        // Dispatch clears a missing environment or XDG folder. Keep its identity on retry.
        crate::context_command::resolve_named(None)?.path
    } else if context.data_source == "flag" {
        crate::context_command::resolve_named(Some(&context.data_dir))?.path
    } else {
        context.data_dir.clone()
    };
    let exe = std::env::current_exe().map_err(io_failure)?;
    let mut plan = Plan::default();
    let protected = data.canonicalize().unwrap_or_else(|_| data.clone());
    plan.resume(&exe, &protected).map_err(io_failure)?;
    plan.program(&exe, &protected).map_err(io_failure)?;
    for dir in std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).take(256) {
        let other = dir.join("wefton");
        if other.is_file() && other.canonicalize().is_ok_and(|real| real != exe) {
            plan.left.push((
                other,
                "another installation on PATH",
                "PATH 中的另一個安裝版本",
            ));
        }
    }
    // A second installation may be first on PATH. Name this one explicitly.
    let program = if !plan.remove.is_empty() || prefix_of(&exe).is_some() {
        quote_posix(&exe.to_string_lossy(), false)
    } else {
        "wefton".into()
    };
    let mut next = PrintedCommand::new(&program, &["uninstall"])
        .arg("--yes")
        .flag("plan", plan.id());
    if context.data_source == "flag" {
        next = next.flag("data-dir", format!("{}/", data.display()));
    }
    let command = next.to_string();
    let left: Vec<_> = plan
        .left
        .iter()
        .map(|(path, why, _)| serde_json::json!({"path": path, "why": why}))
        .collect();
    if !yes {
        let sizes = data_sizes(&data);
        if json {
            let remove: Vec<_> = plan
                .remove
                .iter()
                .map(|(kind, item)| serde_json::json!({"kind": kind, "path": item.path}))
                .collect();
            let result = serde_json::json!({
                "ok":true, "applied":false, "planId":plan.id(), "remove":remove,
                "notes":[staying_warning()], "leftOver":left, "kept":[data], "next":command,
                "dataSizes": data_sizes_json(&sizes),
            });
            writeln!(out, "{result}").map_err(io_failure)?;
        } else {
            writeln!(out, "{}", pick("Planned changes:", "預計變更：")).map_err(io_failure)?;
            for (_, item) in &plan.remove {
                writeln!(out, "  {}", item.path.display()).map_err(io_failure)?;
            }
            show_left(&plan, wefton_cli::ui_text::lang(), out)?;
            writeln!(out, "{}", staying_warning()).map_err(io_failure)?;
            for line in data_lines(&data, &sizes) {
                writeln!(out, "{line}").map_err(io_failure)?;
            }
            writeln!(out, "{} {command}", pick("To do it:", "執行移除：")).map_err(io_failure)?;
        }
        return Ok(ExitCode::Success);
    }
    // A host agent has a binding, so it cannot claim to be a person.
    // Dispatch binds its actor and the live lease decides its authority.
    if wefton_cli::sandbox_role::answer().place != wefton_cli::sandbox_role::SandboxPlace::Outside
        || context.data_source == "worker-cli"
        || !authorized(context, &data)
    {
        return Err(refusal("leader_required",
            "Only a person or the leader on the host can uninstall wefton. A leader can select the project with WEFTON_PROJECT. / 只有主機上的本人或負責人可解除安裝 wefton。負責人請用 WEFTON_PROJECT 指定專案。".into()));
    }
    if plan_id.as_deref() != Some(plan.id().as_str()) {
        return Err(refusal(
            "uninstall_plan_changed",
            "what would be removed is not the plan you named; run `wefton uninstall` again and use the command it prints / 將移除的內容與指定的計畫不同；請重新執行 `wefton uninstall` 並使用它印出的指令".into(),
        ));
    }
    check_idle(&data)?;
    let _hold = hold_whole(&data, &command)?;
    if let Some(record) = &plan.record {
        record.verify().map_err(io_failure)?;
    }
    for (_, item) in &plan.remove {
        item.preflight().map_err(|err| named_failure(item, err))?;
    }
    let mut removed = Vec::new();
    for (_, item) in &plan.remove {
        item.unlink().map_err(|err| named_failure(item, err))?;
        removed.push(&item.path);
        if !json {
            writeln!(
                out,
                "{} {}",
                pick("Removed:", "已移除："),
                item.path.display()
            )
            .map_err(io_failure)?;
            out.flush().map_err(io_failure)?;
        }
    }
    let sizes = data_sizes(&data);
    // Under the install lock, after the idle check (see slice_outcome).
    let slice = slice_outcome(&data);
    let delete = delete_command(&data);
    if json {
        let mut notes: Vec<String> = slice
            .as_ref()
            .map(|ended| vec![slice_line(ended)])
            .unwrap_or_default();
        notes.push(staying_warning());
        let result = serde_json::json!({
            "ok":true,"applied":true,"removed":removed,"failed":[],
            "kept":[data],"leftOver":left,"notes":notes,
            "dataSizes": data_sizes_json(&sizes),
            "deleteCommand": delete,
            "slice": slice.as_ref().map(|ended| serde_json::json!({
                "name": ended.name,
                "ended": ended.ended,
            })),
        });
        writeln!(out, "{result}").map_err(io_failure)?;
    } else {
        show_left(&plan, wefton_cli::ui_text::lang(), out)?;
        if removed.is_empty() {
            writeln!(
                out,
                "{}",
                pick("Nothing left to remove.", "沒有可移除的項目了。")
            )
            .map_err(io_failure)?;
        }
        writeln!(out, "{}", staying_warning()).map_err(io_failure)?;
        for line in data_lines(&data, &sizes) {
            writeln!(out, "{line}").map_err(io_failure)?;
        }
        for line in delete_lines(&data) {
            writeln!(out, "{line}").map_err(io_failure)?;
        }
        if let Some(ended) = &slice {
            writeln!(out, "{}", slice_line(ended)).map_err(io_failure)?;
        }
    }
    Ok(ExitCode::Success)
}

fn data_sizes_json(sizes: &DataSizes) -> serde_json::Value {
    use wefton_process::space_disk::DiskStatus;
    let status = match sizes.status {
        DiskStatus::Complete => "complete",
        DiskStatus::Partial => "partial",
        DiskStatus::Unconfirmed => "unconfirmed",
    };
    serde_json::json!({
        "downloadsMB": sizes.downloads_mb,
        "recordsMB": sizes.records_mb,
        "status": status,
    })
}

fn show_left(
    plan: &Plan,
    lang: wefton_cli::cli_output::Language,
    out: &mut dyn Write,
) -> Result<(), WeftonError> {
    use wefton_cli::ui_text::pick_lang;
    let label = pick_lang(lang.clone(), "Left alone:", "保留不動：");
    for (path, en, zh) in &plan.left {
        let why = pick_lang(lang.clone(), en, zh);
        writeln!(out, "{label} {} ({why})", path.display()).map_err(io_failure)?;
    }
    Ok(())
}

fn named_failure(item: &Entry, err: io::Error) -> WeftonError {
    io_failure(io::Error::new(
        err.kind(),
        format!("{}: {err}", item.path.display()),
    ))
}

/// What stays behind after the program is gone: seats' work copies
/// in the data folder may hold uncommitted work and commits that were
/// never joined to main, and `refs/wefton/*` stay in the person's
/// project repositories. Both sentences name the command to look.
/// Shared by the preview and the applied note, so the two can never
/// drift apart.
const STAYING_WARNING_EN: &str = "Seats' work copies inside it may hold uncommitted work and commits that were never joined to main: before you delete the folder, look inside each work copy with `git -C <copy> status` and `git -C <copy> branch -vva`. `refs/wefton/*` (including `refs/wefton/kept/*`) stay in your project repositories; list them with `git -C <repo> for-each-ref 'refs/wefton/*'` and inspect each with `git -C <repo> log --oneline -5 <ref>`.";
const STAYING_WARNING_ZH: &str = "其中席位的工作副本可能有未提交的變更和從未合併到主分支的提交：刪除資料夾之前，請在每個工作副本中執行 `git -C <copy> status` 和 `git -C <copy> branch -vva` 查看。`refs/wefton/*`（包括 `refs/wefton/kept/*`）會留在專案儲存庫中；請在每個儲存庫中執行 `git -C <repo> for-each-ref 'refs/wefton/*'` 列出，並以 `git -C <repo> log --oneline -5 <ref>` 逐一查看。";

fn staying_warning() -> String {
    pick(STAYING_WARNING_EN, STAYING_WARNING_ZH).to_owned()
}

/// What is really on disk, in the two halves the person decides about:
/// downloaded programs and models (fetched again at any time) and
/// projects' records and sign-ins (not fetched again). One bounded walk;
/// unreadable entries read as a lower bound, never as zero.
struct DataSizes {
    downloads_mb: u64,
    records_mb: u64,
    status: wefton_process::space_disk::DiskStatus,
}

const SIZE_WALK_BUDGET: Duration = Duration::from_secs(10);

fn data_sizes(data: &Path) -> DataSizes {
    use wefton_process::space_disk::{DiskRoot, DiskStatus, walk_roots};
    let mut roots = Vec::new();
    for name in ["runtimes", "prepared-runtimes", "models"] {
        let dir = data.join(name);
        if dir.is_dir() {
            roots.push(DiskRoot {
                kind: "downloads".to_owned(),
                path: dir,
            });
        }
    }
    if data.is_dir() {
        roots.push(DiskRoot {
            kind: "records".to_owned(),
            path: data.to_owned(),
        });
    }
    let deadline = std::time::Instant::now() + SIZE_WALK_BUDGET;
    let usage = walk_roots(&roots, deadline);
    let mb = |kind: &str| {
        usage
            .by_kind
            .get(kind)
            .map(|kind_use| kind_use.allocated / 1_000_000)
            .unwrap_or(0)
    };
    // Longest-prefix roots win, so the two halves never share a file.
    let (downloads_mb, records_mb) = match usage.status {
        DiskStatus::Unconfirmed => (0, 0),
        _ => (mb("downloads"), mb("records")),
    };
    DataSizes {
        downloads_mb,
        records_mb,
        status: usage.status,
    }
}

fn size_line(
    label_en: &str,
    label_zh: &str,
    mb: u64,
    status: wefton_process::space_disk::DiskStatus,
) -> String {
    use wefton_process::space_disk::DiskStatus;
    let label = pick(label_en, label_zh);
    match status {
        DiskStatus::Complete => format!("  {label}: {mb} MB"),
        DiskStatus::Partial => pick(
            &format!("  {label}: at least {mb} MB"),
            &format!("  {label}：至少 {mb} MB"),
        )
        .to_owned(),
        DiskStatus::Unconfirmed => pick(
            &format!("  {label}: could not be counted"),
            &format!("  {label}：無法計算"),
        )
        .to_owned(),
    }
}

fn data_lines(data: &Path, sizes: &DataSizes) -> Vec<String> {
    use wefton_process::space_disk::DiskStatus;
    let mut lines = vec![format!(
        "{} {}:",
        pick("Your data stays in", "資料會保留在"),
        data.display()
    )];
    lines.push(size_line(
        "Downloaded programs and models",
        "已下載的程式和模型",
        sizes.downloads_mb,
        sizes.status,
    ));
    lines.push(size_line(
        "Projects' records and sign-ins",
        "專案紀錄和登入資料",
        sizes.records_mb,
        sizes.status,
    ));
    if sizes.status == DiskStatus::Unconfirmed {
        lines.push(
            pick(
                "  The folder could not be counted in time; it may be large.",
                "  無法及時計算資料夾大小；可能很大。",
            )
            .to_owned(),
        );
    }
    lines
}

/// The way to delete the data folder, typed as printed: writable first
/// (the runtime snapshots are read-only), then removed. Always printed,
/// never run: removal of data is never done unasked. Both halves are
/// quoted by the printed-command type; a name that ends in a line break
/// has no single-line form, so there is no command, only one sentence.
fn delete_command(data: &Path) -> String {
    // Raw bytes travel through so a name that is not valid UTF-8 still
    // runs with exactly its true bytes.
    let dir = data.as_os_str();
    if dir.as_encoded_bytes().ends_with(b"\n") {
        return line_break_notice(&dir.to_string_lossy());
    }
    let chmod = PrintedCommand::new("chmod", &["-R", "u+w"])
        .dash()
        .arg_bytes(dir);
    let rm = PrintedCommand::new("rm", &["-rf"]).dash().arg_bytes(dir);
    format!("{} && {}", chmod.to_sh(), rm.to_sh())
}

fn delete_lines(data: &Path) -> Vec<String> {
    vec![
        pick(
            "To delete the folder yourself, run:",
            "要自行刪除該資料夾，請執行：",
        )
        .to_owned(),
        format!("  {}", delete_command(data)),
    ]
}

/// What the run slice of this data folder came to: named when it was
/// left active, ended when it was empty and ours.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
struct SliceOutcome {
    name: String,
    ended: bool,
}

/// The user bus systemctl would ask. Without XDG_RUNTIME_DIR the
/// per-user default still answers when another session runs the manager.
#[cfg(target_os = "linux")]
fn user_bus() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR").filter(|dir| !dir.is_empty()) {
        return PathBuf::from(dir).join("bus");
    }
    PathBuf::from(format!(
        "/run/user/{}/bus",
        rustix::process::getuid().as_raw()
    ))
}

/// Whether the slice answers active. A probe that cannot run (no user
/// manager to ask) reads as inactive: there is nothing of ours to end.
/// Without a bus there are no user units at all, so that case answers
/// from the filesystem and never spawns.
#[cfg(target_os = "linux")]
fn slice_active(name: &str) -> bool {
    use wefton_process::bounded::{BoundedSpec, BoundedStdin, run_bounded};
    if !Path::new("/usr/bin/systemctl").is_file() {
        return false;
    }
    if user_bus().symlink_metadata().is_err() {
        return false;
    }
    let mut env = std::collections::BTreeMap::new();
    if let Ok(dir) = std::env::var("XDG_RUNTIME_DIR") {
        env.insert("XDG_RUNTIME_DIR".to_owned(), dir);
    }
    let outcome = run_bounded(BoundedSpec {
        program: "/usr/bin/systemctl".to_owned(),
        args: vec!["--user".to_owned(), "is-active".to_owned(), name.to_owned()],
        env,
        cwd: PathBuf::from("/"),
        stdin: BoundedStdin::Null,
        timeout: Duration::from_secs(5),
        cleanup: Duration::from_secs(1),
        max_output: 4096,
        stdout_cap: 4096,
        stderr_cap: 4096,
        appcontainer_sid: None,
    });
    !outcome.timed_out && outcome.exit_code() == Some(0)
}

/// Name the run slice when it is left, and end it when it is empty and
/// ours. Runs under the install lock, after the idle check: no new turn
/// can start (every start takes the install's shared lock), so nothing
/// new can move under the slice between the empty check and the stop.
#[cfg(target_os = "linux")]
fn slice_outcome(data: &Path) -> Option<SliceOutcome> {
    use wefton_isolation_backends::bwrap_launch::{pool_slice_name, release_removed_pool_slice};
    let name = pool_slice_name(data);
    if !slice_active(&name) {
        return None;
    }
    release_removed_pool_slice(&name);
    let ended = !slice_active(&name);
    Some(SliceOutcome { name, ended })
}

#[cfg(not(target_os = "linux"))]
fn slice_outcome(_data: &Path) -> Option<SliceOutcome> {
    None
}

fn slice_line(outcome: &SliceOutcome) -> String {
    if outcome.ended {
        pick(
            &format!("The empty run slice {} is stopped.", outcome.name),
            &format!("空的執行切片 {} 已停止。", outcome.name),
        )
        .to_owned()
    } else {
        pick(
            &format!(
                "Run slice {} is still active; stop it yourself with: systemctl --user stop {}",
                outcome.name, outcome.name
            ),
            &format!(
                "執行切片 {} 仍在運作；請自行停止：systemctl --user stop {}",
                outcome.name, outcome.name
            ),
        )
        .to_owned()
    }
}

/// Live SQLite reads can create sidecars. Only consult a checkpointed
/// leadership lease, and only for an agent claiming the lead.
fn authorized(context: &GlobalContext, data: &Path) -> bool {
    use wefton_policy_rules::lead::{LeadProof, may_lead};
    use wefton_storage::st_store::sqlite_snapshot::{
        quiet_snapshot_ids_at, quiet_snapshot_record_at,
    };
    let Some(actor) = context.actor.as_deref() else {
        // No actor on a terminal is the person; over MCP, a channel, a
        // binding or a sandbox it is nobody.
        return wefton_cli::person::admit_person(
            Some(&crate::app_entry::setup_flow::human_actor()),
            context.data_source == "worker-cli",
        )
        .is_ok();
    };
    if may_lead(&LeadProof {
        actor,
        leader_id: None,
    }) {
        // A human claim still faces the one person question; the lease
        // check below decides agent claims.
        return wefton_cli::person::admit_person(Some(actor), context.data_source == "worker-cli")
            .is_ok();
    }
    let end = std::time::Instant::now() + Duration::from_secs(5);
    let projects = if let Some(project) = &context.project {
        if !matches!(
            quiet_snapshot_record_at(data, "projects", project, end),
            Ok(Some(_))
        ) {
            return false;
        }
        vec![project.clone()]
    } else {
        quiet_snapshot_ids_at(data, "projects", 256, end).unwrap_or_default()
    };
    projects.iter().any(|project| {
        if project.is_empty()
            || project.len() > 128
            || !project
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return false;
        }
        let dir = data.join("projects").join(project);
        let Ok(Some(row)) = quiet_snapshot_record_at(&dir, "leases", project, end) else {
            return false;
        };
        let holder = crate::red_list_command::active_holder(&row);
        may_lead(&LeadProof {
            actor,
            leader_id: holder.as_deref(),
        })
    })
}

#[cfg(all(test, target_os = "linux"))]
#[path = "uninstall_command_tests.rs"]
mod tests;

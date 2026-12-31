//! Run one measured child: GNU time for wall/CPU/peak RSS plus a /proc
//! sampler for the process tree (Linux only). xtask code is development
//! tooling, never shipped.
//!
//! 單次測量：以 GNU time 量測時間與記憶體峰值，另以 /proc 取樣行程樹。

use std::collections::BTreeMap;
#[cfg(target_os = "linux")]
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
#[cfg(target_os = "linux")]
use std::process::{Child, Command, Stdio};
#[cfg(target_os = "linux")]
use std::sync::Arc;
#[cfg(target_os = "linux")]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(target_os = "linux")]
use std::time::{Duration, Instant};

/// One measured run. RSS is in KiB, times in seconds; `peak_procs` /
/// `peak_fds` are the peak processes and open files observed at the same
/// time, sampled every 5 ms (lower bounds for very fast commands that exit
/// between two samples).
#[derive(Debug, Clone, Default)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub struct Sample {
    pub wall_s: f64,
    pub user_s: f64,
    pub sys_s: f64,
    pub max_rss_kb: u64,
    pub vol_ctx: u64,
    pub invol_ctx: u64,
    pub fs_in: u64,
    pub fs_out: u64,
    pub peak_procs: u64,
    pub peak_fds: u64,
    pub exit_ok: bool,
    pub stdout: Vec<u8>,
    pub stderr_tail: String,
}

impl Sample {
    pub fn cpu_s(&self) -> f64 {
        self.user_s + self.sys_s
    }
}

#[cfg(any(test, target_os = "linux"))]
fn parse_wall(line: &str) -> f64 {
    // The key itself holds colons; the value follows the last ": ".
    let value = line.rsplit(": ").next().unwrap_or("").trim();
    let mut seconds = 0.0;
    for part in value.split(':') {
        seconds = seconds * 60.0 + part.parse::<f64>().unwrap_or(0.0);
    }
    seconds
}

#[cfg(any(test, target_os = "linux"))]
fn num(line: &str) -> u64 {
    line.split(':')
        .next_back()
        .unwrap_or("")
        .trim()
        .parse()
        .unwrap_or(0)
}

#[cfg(any(test, target_os = "linux"))]
fn secs(line: &str) -> f64 {
    line.split(':')
        .next_back()
        .unwrap_or("")
        .trim()
        .parse()
        .unwrap_or(0.0)
}

/// True when GNU time output carries its counters. A run whose time file
/// lacks them is an invalid measurement and must fail, never parse as zero.
#[cfg(any(test, target_os = "linux"))]
fn has_time_keys(text: &str) -> bool {
    text.contains("Elapsed (wall clock) time")
        && text.contains("User time (seconds)")
        && text.contains("System time (seconds)")
        && text.contains("Maximum resident set size (kbytes)")
}

/// Parse `/usr/bin/time -v` output. Callers check [`has_time_keys`] first;
/// missing keys stay zero only for partial reads in tests.
#[cfg(any(test, target_os = "linux"))]
pub fn parse_time_output(text: &str) -> Sample {
    let mut sample = Sample::default();
    for line in text.lines() {
        let key = line.split(':').next().unwrap_or("").trim();
        match key {
            "Elapsed (wall clock) time (h" => sample.wall_s = parse_wall(line),
            "User time (seconds)" => sample.user_s = secs(line),
            "System time (seconds)" => sample.sys_s = secs(line),
            "Maximum resident set size (kbytes)" => sample.max_rss_kb = num(line),
            "Voluntary context switches" => sample.vol_ctx = num(line),
            "Involuntary context switches" => sample.invol_ctx = num(line),
            "File system inputs" => sample.fs_in = num(line),
            "File system outputs" => sample.fs_out = num(line),
            _ => {}
        }
    }
    sample
}

/// Count marked processes and their open files right now, skipping the
/// GNU time wrapper itself (its pid is `exclude`).
#[cfg(target_os = "linux")]
fn sample_tree(marker: &str, exclude: u32) -> (u64, u64) {
    let mut procs = 0;
    let mut fds = 0;
    let Ok(proc) = std::fs::read_dir("/proc") else {
        return (0, 0);
    };
    for entry in proc.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        if name.parse::<u32>().ok() == Some(exclude) {
            continue;
        }
        let env = std::fs::read(entry.path().join("environ")).unwrap_or_default();
        if !env.split(|b| *b == 0).any(|pair| pair == marker.as_bytes()) {
            continue;
        }
        procs += 1;
        if let Ok(dir) = std::fs::read_dir(entry.path().join("fd")) {
            fds += dir.count() as u64;
        }
        // Children that already exited stay visible only as zombies; reading
        // `task` keeps threaded children honest without following them.
        if let Ok(dir) = std::fs::read_dir(entry.path().join("task")) {
            let threads = dir.count().saturating_sub(1) as u64;
            procs += threads;
        }
    }
    (procs, fds)
}

/// Fields of /proc/<pid>/stat after the `(comm)`, as strings. Field N of
/// the stat line is index N-3 here (pid and comm come first).
#[cfg(target_os = "linux")]
fn stat_fields(pid: u32) -> Option<Vec<String>> {
    let raw = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
    let end = raw.iter().rposition(|&b| b == b')')?;
    let rest = std::str::from_utf8(&raw[end + 1..]).ok()?;
    Some(rest.split_whitespace().map(str::to_owned).collect())
}

/// Live (non-zombie) members of one process group: every pid whose stat
/// line names `pgid` as its group. Sampling and leftover-NAMING only; this
/// list never feeds a signal. Membership comes from the same stat read that
/// names the group, so a recycled pid can only join when it really joins
/// the group (an explicit setpgid in our session), never by number reuse.
///
/// 存活的群組成員，只用於取樣與具名，不用於結束行程。
#[cfg(target_os = "linux")]
pub fn group_member_pids(pgid: u32) -> Vec<u32> {
    let mut out = Vec::new();
    let Ok(proc) = std::fs::read_dir("/proc") else {
        return out;
    };
    for entry in proc.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(pid) = name.parse::<u32>() else {
            continue;
        };
        let Some(fields) = stat_fields(pid) else {
            continue;
        };
        // state == field 3 (index 0), pgrp == field 5 (index 2).
        if fields.first().is_some_and(|s| s == "Z" || s == "X") {
            continue;
        }
        if fields.get(2).and_then(|g| g.parse::<u32>().ok()) == Some(pgid) {
            out.push(pid);
        }
    }
    out.sort_unstable();
    out
}

/// Short command name from /proc/<pid>/comm, for naming leftovers.
#[cfg(target_os = "linux")]
pub fn proc_comm(pid: u32) -> Option<String> {
    std::fs::read_to_string(format!("/proc/{pid}/comm"))
        .ok()
        .map(|s| s.trim().to_owned())
}

/// Start time (field 22, clock ticks since boot) from /proc/<pid>/stat.
/// The idle daemon row pins this at first sight: a changed value means the
/// pid was reused and the original is gone.
#[cfg(target_os = "linux")]
pub fn proc_start_time(pid: u32) -> Option<u64> {
    stat_fields(pid)?.get(19)?.parse().ok()
}

/// (utime, stime) in clock ticks from /proc/<pid>/stat.
#[cfg(target_os = "linux")]
pub fn proc_times(pid: u32) -> Option<(u64, u64)> {
    let fields = stat_fields(pid)?;
    // Fields 14/15 follow the comm: index 11/12 after the split.
    let user = fields.get(11)?.parse().ok()?;
    let sys = fields.get(12)?.parse().ok()?;
    Some((user, sys))
}

/// (VmHWM KiB, voluntary, involuntary) from /proc/<pid>/status.
#[cfg(target_os = "linux")]
pub fn proc_status(pid: u32) -> Option<(u64, u64, u64)> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let mut hwm = 0;
    let mut vol = 0;
    let mut invol = 0;
    for line in text.lines() {
        if let Some(value) = line.strip_prefix("VmHWM:") {
            hwm = value.split_whitespace().next()?.parse().unwrap_or(0);
        } else if let Some(value) = line.strip_prefix("voluntary_ctxt_switches:") {
            vol = value.trim().parse().unwrap_or(0);
        } else if let Some(value) = line.strip_prefix("nonvoluntary_ctxt_switches:") {
            invol = value.trim().parse().unwrap_or(0);
        }
    }
    Some((hwm, vol, invol))
}

/// A directory this run created and owns: held open since creation so
/// deletion goes through the handle's identity, never through a link.
/// Only this directory (and fresh paths under it) may ever be removed.
pub struct OwnedDir {
    pub path: PathBuf,
    #[cfg_attr(not(unix), allow(dead_code))]
    handle: std::fs::File,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
}

/// Unpredictable hex from the OS (Linux) for run/build directory names.
#[cfg(target_os = "linux")]
fn rand_hex() -> String {
    use std::io::Read;
    let mut bytes = [0u8; 8];
    if let Ok(mut urandom) = std::fs::File::open("/dev/urandom") {
        let _ = urandom.read_exact(&mut bytes);
    } else {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        bytes = (nanos as u64 ^ std::process::id() as u64).to_le_bytes();
    }
    bytes.iter().fold(String::new(), |mut s, b| {
        use std::fmt::Write as _;
        let _ = write!(s, "{b:02x}");
        s
    })
}

#[cfg(not(target_os = "linux"))]
fn rand_hex() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!(
        "{:016x}{:08x}",
        nanos ^ (std::process::id() as u128) << 64,
        std::process::id()
    )
}

impl OwnedDir {
    /// Create `<parent>/<prefix>-<pid>-<rand16>` with `create_dir` (which
    /// fails when the name is taken, so a pre-existing entry is never
    /// reused), mode 0700, and hold it open. Retries on name collision.
    pub fn create(parent: &Path, prefix: &str) -> Result<Self, String> {
        for _ in 0..100 {
            let path = parent.join(format!("{prefix}-{}-{}", std::process::id(), rand_hex()));
            match std::fs::create_dir(&path) {
                Ok(()) => {
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))
                            .map_err(|e| format!("chmod {}: {e} / 權限失敗", path.display()))?;
                    }
                    let handle = std::fs::File::open(&path)
                        .map_err(|e| format!("open {}: {e} / 開啟失敗", path.display()))?;
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::MetadataExt;
                        let meta = handle
                            .metadata()
                            .map_err(|e| format!("stat {}: {e} / 狀態失敗", path.display()))?;
                        return Ok(Self {
                            path,
                            handle,
                            dev: meta.dev(),
                            ino: meta.ino(),
                        });
                    }
                    #[cfg(not(unix))]
                    {
                        return Ok(Self { path, handle });
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => {
                    return Err(format!("create {}: {error} / 建目錄失敗", path.display()));
                }
            }
        }
        Err(format!(
            "no fresh name under {} / 無可用目錄名",
            parent.display()
        ))
    }

    /// True when `path` still names this same directory (same device and
    /// inode as the held handle on Unix; a real directory, never a link,
    /// everywhere).
    fn owns(&self, path: &Path) -> bool {
        let Ok(meta) = std::fs::symlink_metadata(path) else {
            return false;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return false;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.dev() != self.dev || meta.ino() != self.ino {
                return false;
            }
            let Ok(held) = self.handle.metadata() else {
                return false;
            };
            held.dev() == self.dev && held.ino() == self.ino
        }
        #[cfg(not(unix))]
        {
            true
        }
    }
}

/// Create a fresh directory for this run: the path must stay under the
/// owned root (no `..` escape), every level must be a real directory
/// (never a link), and the final path must not exist at all. Anything
/// already there — file, dir, or link — is refused, never reused.
pub fn fresh_dir(owned: &OwnedDir, path: &Path) -> Result<(), String> {
    let rel = path.strip_prefix(&owned.path).map_err(|_| {
        format!(
            "refusing {} outside the run dir / 拒絕工作目錄之外",
            path.display()
        )
    })?;
    let mut current = owned.path.clone();
    let mut components = rel.components().peekable();
    while let Some(component) = components.next() {
        current = current.join(component);
        let last = components.peek().is_none();
        match std::fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(format!(
                    "{} is a link; refusing / 是連結，拒絕",
                    current.display()
                ));
            }
            Ok(meta) if meta.is_dir() => {
                if last {
                    return Err(format!(
                        "{} already exists; refusing to reuse it / 已存在，拒絕重用",
                        current.display()
                    ));
                }
            }
            Ok(_) => {
                return Err(format!(
                    "{} is not a directory; refusing / 非目錄，拒絕",
                    current.display()
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir(&current)
                    .map_err(|e| format!("create {}: {e} / 建目錄失敗", current.display()))?;
            }
            Err(error) => {
                return Err(format!("stat {}: {error} / 狀態失敗", current.display()));
            }
        }
    }
    Ok(())
}

/// Write a fresh file: refuses when anything (file, dir, or link) already
/// names the path. For files this run creates once.
pub fn fresh_write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Err(format!(
            "{} already exists; refusing to touch it / 已存在，拒絕覆寫",
            path.display()
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => std::fs::write(path, bytes)
            .map_err(|e| format!("write {}: {e} / 寫入失敗", path.display())),
        Err(error) => Err(format!("stat {}: {error} / 狀態失敗", path.display())),
    }
}

/// Overwrite a file that must already be a real file (never a link).
/// For the one config file this run reads and extends.
pub fn rewrite_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(format!(
            "{} is a link; refusing / 是連結，拒絕",
            path.display()
        )),
        Ok(meta) if meta.is_file() => std::fs::write(path, bytes)
            .map_err(|e| format!("write {}: {e} / 寫入失敗", path.display())),
        Ok(_) => Err(format!(
            "{} is not a file; refusing / 非檔案，拒絕",
            path.display()
        )),
        Err(error) => Err(format!("stat {}: {error} / 狀態失敗", path.display())),
    }
}

/// Remove the owned directory and only it: rename it aside to an
/// unguessable name first (atomic; renaming a planted link moves the link,
/// never follows it), verify the held identity there, then delete without
/// following links. On any mismatch nothing is deleted and the entry is
/// renamed back.
pub fn remove_owned_dir(owned: &OwnedDir, parent: &Path) -> Result<(), String> {
    for _ in 0..10 {
        let trash = parent.join(format!("trash-{}-{}", std::process::id(), rand_hex()));
        if std::fs::symlink_metadata(&trash).is_ok() {
            continue;
        }
        if let Err(error) = std::fs::rename(&owned.path, &trash) {
            return Err(format!(
                "rename {} aside failed ({error}); deleting nothing / 無法移開，什麼都不刪",
                owned.path.display()
            ));
        }
        if !owned.owns(&trash) {
            let _ = std::fs::rename(&trash, &owned.path);
            return Err(format!(
                "{} is no longer our directory (moved or linked); deleting nothing / 已非我目錄，什麼都不刪",
                owned.path.display()
            ));
        }
        delete_tree(&trash)?;
        return Ok(());
    }
    Err("no trash name available / 無可用暫存名".to_string())
}

/// Recursively delete a tree that was just identity-verified: links are
/// unlinked, never followed. Folders are made listable first; files keep
/// their mode, because one may be a hard link to a file outside the tree.
fn delete_tree(path: &Path) -> Result<(), String> {
    let mut stack = vec![path.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(meta) = std::fs::symlink_metadata(&current) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&current, std::fs::Permissions::from_mode(0o755));
            }
            match std::fs::read_dir(&current) {
                Ok(entries) => {
                    for entry in entries.flatten() {
                        stack.push(entry.path());
                    }
                }
                Err(error) => {
                    return Err(format!("list {}: {error} / 列目錄失敗", current.display()));
                }
            }
        }
    }
    std::fs::remove_dir_all(path).map_err(|e| format!("remove {}: {e} / 刪除失敗", path.display()))
}

/// Median of a non-empty list (average of the two middles when even).
pub fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(|a, b| a.total_cmp(b));
    let mid = values.len() / 2;
    if values.len().is_multiple_of(2) {
        (values[mid - 1] + values[mid]) / 2.0
    } else {
        values[mid]
    }
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub struct RunOptions<'a> {
    pub program: &'a Path,
    pub args: &'a [&'a str],
    pub owned_args: Vec<String>,
    pub env: &'a BTreeMap<String, String>,
    /// Bytes for stdin (closed after the write), if any.
    pub stdin_payload: Option<&'a [u8]>,
    /// stdout lines to read before closing stdin (MCP dialogues).
    pub reply_lines: usize,
    pub marker: String,
    pub time_file: PathBuf,
}

#[cfg(target_os = "linux")]
fn spawn_timed(options: &RunOptions<'_>) -> std::io::Result<Child> {
    let mut command = Command::new("/usr/bin/time");
    command
        .arg("-v")
        .arg("-o")
        .arg(&options.time_file)
        .arg("--")
        .arg(options.program);
    for arg in options.args {
        command.arg(arg);
    }
    for arg in &options.owned_args {
        command.arg(arg);
    }
    // Fixed environment, as documented: nothing unlisted leaks in (a stray
    // LC_ALL would even translate GNU time's keys and break the parse).
    command.env_clear();
    for (key, value) in options.env {
        command.env(key, value);
    }
    command.env("PERF_MARKER", &options.marker);
    command
        .stdin(
            if options.stdin_payload.is_some() || options.reply_lines > 0 {
                Stdio::piped()
            } else {
                Stdio::null()
            },
        )
        // stdout is always piped: `wait_with_output` below reads it in
        // both modes (dialogue bytes or the plain capture).
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command.spawn()
}

/// Run once under GNU time with the sampler attached. Unix only; other
/// platforms refuse with a bilingual message.
#[cfg(target_os = "linux")]
pub fn run_once(options: &RunOptions<'_>) -> Result<Sample, String> {
    if !Path::new("/usr/bin/time").is_file() {
        return Err("need /usr/bin/time (GNU time) / 需要 GNU time".to_string());
    }
    let _ = std::fs::remove_file(&options.time_file);
    let mut child =
        spawn_timed(options).map_err(|error| format!("spawn failed / 啟動失敗: {error}"))?;
    let done = Arc::new(AtomicBool::new(false));
    let marker = format!("PERF_MARKER={}", options.marker);
    let sampler_done = done.clone();
    let wrapper = child.id();
    let sampler = std::thread::spawn(move || {
        let mut procs = 0;
        let mut fds = 0;
        while !sampler_done.load(Ordering::Relaxed) {
            let (p, f) = sample_tree(&marker, wrapper);
            procs = procs.max(p);
            fds = fds.max(f);
            std::thread::sleep(Duration::from_millis(5));
        }
        let (p, f) = sample_tree(&marker, wrapper);
        (procs.max(p), fds.max(f))
    });
    // NOTE: stdout is never pre-read here. `read_to_end` before the wait
    // deadlocks once stderr (undrained meanwhile) fills its 64 KiB pipe;
    // `wait_with_output` below drains both pipes concurrently.
    let mut dialogue = Vec::new();
    if options.reply_lines > 0 {
        let mut stdin = child.stdin.take();
        let reader = BufReader::new(child.stdout.take().expect("piped stdout"));
        if let (Some(payload), Some(pipe)) = (options.stdin_payload, stdin.as_mut()) {
            let _ = pipe.write_all(payload);
            let _ = pipe.flush();
        }
        let mut lines = 0;
        for line in reader.bytes() {
            let byte = line.unwrap_or(0);
            dialogue.push(byte);
            if byte == b'\n' {
                lines += 1;
                if lines >= options.reply_lines {
                    break;
                }
            }
        }
        drop(stdin);
    } else if let (Some(payload), Some(mut pipe)) = (options.stdin_payload, child.stdin.take()) {
        let _ = pipe.write_all(payload);
    }
    let output = child
        .wait_with_output()
        .map_err(|error| format!("wait failed / 等待失敗: {error}"))?;
    done.store(true, Ordering::Relaxed);
    let (peak_procs, peak_fds) = sampler.join().unwrap_or((0, 0));
    // GNU time wrote the counters next to the child; a short grace covers a
    // slow page cache on the first run of the machine.
    let start = Instant::now();
    while options.time_file.metadata().is_err() && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(10));
    }
    let text = std::fs::read_to_string(&options.time_file).unwrap_or_default();
    if !has_time_keys(&text) {
        return Err("GNU time wrote no counters / 時間輸出缺少欄位".to_string());
    }
    let mut sample = parse_time_output(&text);
    sample.peak_procs = peak_procs.max(1);
    sample.peak_fds = peak_fds;
    sample.exit_ok = output.status.success();
    sample.stdout = if options.reply_lines > 0 {
        dialogue
    } else {
        output.stdout
    };
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    sample.stderr_tail = stderr.chars().rev().take(400).collect::<String>();
    Ok(sample)
}

#[cfg(not(target_os = "linux"))]
pub fn run_once(_options: &RunOptions<'_>) -> Result<Sample, String> {
    Err("perf measure needs Linux / 效能量測需要 Linux".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gnu_time_output_parses() {
        let text = "\tElapsed (wall clock) time (h:mm:ss or m:ss): 0:00.12\n\
             \tUser time (seconds): 0.07\n\tSystem time (seconds): 0.02\n\
             \tMaximum resident set size (kbytes): 12345\n\tVoluntary context switches: 9\n\
             \tInvoluntary context switches: 3\n\tFile system inputs: 4\n\tFile system outputs: 8\n";
        let sample = parse_time_output(text);
        assert!((sample.wall_s - 0.12).abs() < 1e-9, "{}", sample.wall_s);
        assert!((sample.cpu_s() - 0.09).abs() < 1e-9);
        assert_eq!(sample.max_rss_kb, 12345);
        assert_eq!(sample.vol_ctx, 9);
        assert_eq!(sample.invol_ctx, 3);
        assert_eq!(sample.fs_in, 4);
        assert_eq!(sample.fs_out, 8);
    }

    #[test]
    fn wall_clock_with_hours_parses() {
        let sample = parse_time_output("\tElapsed (wall clock) time (h:mm:ss or m:ss): 1:02:03\n");
        assert!((sample.wall_s - 3723.0).abs() < 1e-9, "{}", sample.wall_s);
    }

    #[test]
    fn time_keys_gate_invalid_measurements() {
        let full = "\tElapsed (wall clock) time (h:mm:ss or m:ss): 0:00.12\n\
             \tUser time (seconds): 0.07\n\tSystem time (seconds): 0.02\n\
             \tMaximum resident set size (kbytes): 12345\n";
        assert!(has_time_keys(full));
        assert!(!has_time_keys(""));
        assert!(!has_time_keys("\tUser time (seconds): 0.07\n"));
        assert!(!has_time_keys(
            &full.replace("Maximum resident set size", "Missing key")
        ));
    }

    #[test]
    fn median_picks_the_middle() {
        assert_eq!(median(vec![3.0]), 3.0);
        assert_eq!(median(vec![1.0, 3.0, 2.0]), 2.0);
        assert_eq!(median(vec![1.0, 2.0, 3.0, 4.0]), 2.5);
    }
}

/// One timed run under the fixed environment: GNU time's counters parse,
/// and a host without GNU time fails with the documented error (both
/// paths asserted, nothing skipped). Linux-only, like the tool itself.
#[cfg(all(test, target_os = "linux"))]
mod timed_run_tests {
    use super::*;

    #[test]
    fn timed_true_measures_or_reports_missing_gnu_time() {
        let dir = std::env::temp_dir().join(format!(
            "perf-timed-test-{}-{}",
            std::process::id(),
            super::rand_hex()
        ));
        std::fs::create_dir_all(&dir).expect("scratch");
        let env = BTreeMap::from([
            ("PATH".to_string(), "/usr/bin:/bin".to_string()),
            ("HOME".to_string(), dir.to_string_lossy().into_owned()),
            ("TZ".to_string(), "UTC".to_string()),
            ("LANG".to_string(), "C".to_string()),
        ]);
        let options = RunOptions {
            program: Path::new("/bin/true"),
            args: &[],
            owned_args: Vec::new(),
            env: &env,
            stdin_payload: None,
            reply_lines: 0,
            marker: "perf-timed-smoke".to_string(),
            time_file: dir.join("time.txt"),
        };
        match run_once(&options) {
            Ok(sample) => assert!(sample.exit_ok, "true exits ok"),
            Err(error) => assert!(
                error.contains("GNU time"),
                "only acceptable failure without GNU time: {error}"
            ),
        }
        std::fs::remove_dir_all(&dir).expect("remove scratch");
    }
}

/// Owned directories: every run owns a fresh 0700 folder; creation refuses
/// anything already there, deletion goes through the held handle and never
/// through a link. Unix-only: the tool itself runs on Linux only.
#[cfg(all(test, unix))]
mod owned_tests {
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    static NEXT: AtomicU64 = AtomicU64::new(0);

    /// A unique scratch parent this test owns (removed at the end).
    struct Scratch {
        path: PathBuf,
    }

    impl Scratch {
        fn create() -> Self {
            let path = std::env::temp_dir().join(format!(
                "perf-owned-test-{}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed),
                super::rand_hex()
            ));
            std::fs::create_dir_all(&path).expect("scratch parent");
            Self { path }
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn owned_names_are_unique_and_private() {
        let scratch = Scratch::create();
        let first = OwnedDir::create(&scratch.path, "run").expect("first run dir");
        let second = OwnedDir::create(&scratch.path, "run").expect("second run dir");
        assert_ne!(first.path, second.path, "every run a folder of its own");
        for owned in [&first, &second] {
            assert!(owned.path.is_dir());
            let mode = std::fs::symlink_metadata(&owned.path)
                .expect("stat")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o700, "mode 0700: {}", owned.path.display());
        }
        remove_owned_dir(&first, &scratch.path).expect("remove first");
        remove_owned_dir(&second, &scratch.path).expect("remove second");
        assert!(!first.path.exists() && !second.path.exists());
    }

    #[test]
    fn fresh_paths_refuse_anything_already_there() {
        let scratch = Scratch::create();
        let owned = OwnedDir::create(&scratch.path, "run").expect("run dir");
        fresh_dir(&owned, &owned.path.join("sub")).expect("fresh subdir");
        fresh_dir(&owned, &owned.path.join("nest").join("deep")).expect("fresh nesting");
        // The final path must be new, even as a directory.
        assert!(fresh_dir(&owned, &owned.path.join("sub")).is_err());
        // Files, links, and escapes are refused, never reused.
        let file = owned.path.join("f");
        std::fs::write(&file, b"x").expect("plant file");
        assert!(fresh_dir(&owned, &file).is_err());
        symlink(owned.path.join("sub"), owned.path.join("l")).expect("plant link");
        assert!(fresh_dir(&owned, &owned.path.join("l")).is_err());
        assert!(fresh_dir(&owned, &scratch.path.join("escape")).is_err());
        assert!(fresh_write(&file, b"y").is_err(), "never overwrite");
        fresh_write(&owned.path.join("w"), b"y").expect("fresh write");
        assert!(
            fresh_write(&owned.path.join("l"), b"y").is_err(),
            "never through a link"
        );
        assert!(rewrite_file(&owned.path.join("w"), b"z").is_ok());
        assert!(rewrite_file(&owned.path.join("l"), b"z").is_err());
        assert!(rewrite_file(&owned.path.join("sub"), b"z").is_err());
        assert!(rewrite_file(&owned.path.join("missing"), b"z").is_err());
        remove_owned_dir(&owned, &scratch.path).expect("remove run dir");
    }

    #[test]
    fn removal_deletes_only_own_tree_and_never_follows_links() {
        let scratch = Scratch::create();
        let outside = scratch.path.join("outside.txt");
        std::fs::write(&outside, b"precious").expect("plant outside file");
        let owned = OwnedDir::create(&scratch.path, "run").expect("run dir");
        let nested = owned.path.join("nest");
        fresh_dir(&owned, &nested).expect("nested");
        std::fs::write(nested.join("ro"), b"read-only").expect("plant ro file");
        std::fs::set_permissions(nested.join("ro"), std::fs::Permissions::from_mode(0o444))
            .expect("chmod ro");
        symlink(&outside, nested.join("escape")).expect("plant escape link");
        symlink(&nested, owned.path.join("dirlink")).expect("plant dir link");
        remove_owned_dir(&owned, &scratch.path).expect("remove run dir");
        assert!(!owned.path.exists(), "own tree is gone");
        let trash_left: Vec<_> = std::fs::read_dir(&scratch.path)
            .expect("list scratch")
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("trash-"))
            .collect();
        assert!(
            trash_left.is_empty(),
            "no trash left behind: {trash_left:?}"
        );
        assert_eq!(
            std::fs::read(&outside)
                .expect("outside survives")
                .as_slice(),
            b"precious",
            "the link target outside is untouched"
        );
        // Removing twice deletes nothing and fails loudly.
        assert!(remove_owned_dir(&owned, &scratch.path).is_err());
    }

    #[test]
    fn removal_keeps_the_mode_of_a_hard_linked_file() {
        use std::os::unix::fs::PermissionsExt;
        let scratch = Scratch::create();
        let outside = scratch.path.join("object");
        std::fs::write(&outside, b"data").expect("outside file");
        std::fs::set_permissions(&outside, std::fs::Permissions::from_mode(0o444))
            .expect("read-only");
        let owned = OwnedDir::create(&scratch.path, "run").expect("run dir");
        std::fs::hard_link(&outside, owned.path.join("object")).expect("link");
        remove_owned_dir(&owned, &scratch.path).expect("remove run dir");
        let meta = std::fs::metadata(&outside).expect("outside stays");
        assert_eq!(meta.permissions().mode() & 0o777, 0o444);
    }

    #[test]
    fn removal_refuses_a_swapped_path() {
        let scratch = Scratch::create();
        let owned = OwnedDir::create(&scratch.path, "run").expect("run dir");
        std::fs::write(owned.path.join("mine"), b"mine").expect("plant own file");
        let elsewhere = scratch.path.join("elsewhere");
        std::fs::create_dir(&elsewhere).expect("plant other dir");
        std::fs::write(elsewhere.join("theirs"), b"theirs").expect("plant their file");
        // Hostile swap: our path now names a link to someone else's dir.
        let parked = scratch.path.join("parked");
        std::fs::rename(&owned.path, &parked).expect("park our dir");
        symlink(&elsewhere, &owned.path).expect("plant swap link");
        let failed = remove_owned_dir(&owned, &scratch.path);
        assert!(failed.is_err(), "a swapped path is never deleted");
        assert_eq!(
            std::fs::read(elsewhere.join("theirs"))
                .expect("theirs survives")
                .as_slice(),
            b"theirs"
        );
        assert_eq!(
            std::fs::read(parked.join("mine"))
                .expect("ours survives")
                .as_slice(),
            b"mine"
        );
        // Cleanup of test-owned paths only.
        std::fs::remove_file(&owned.path).expect("unlink swap");
        std::fs::rename(&parked, &owned.path).expect("restore");
        remove_owned_dir(&owned, &scratch.path).expect("remove run dir");
    }
}

/// Group ownership: every spawned child lives in a group of its own, the
/// group is ended while the leader is still our unreaped child, and the
/// leader is reaped last. Two groups side by side never disturb each other,
/// like two `perf idle` runs. Each body runs in a pid space of its own
/// (`bwrap --unshare-pid --die-with-parent`) when bubblewrap works, else in
/// place with the same assertions; every process ended here is one this
/// test started itself, and every id is checked before use.
#[cfg(all(test, target_os = "linux"))]
mod group_tests {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use wefton_process::kill_tree::KillScope;
    use wefton_process::process_group::{close_group_graceful, grouped_root_exited, spawn_grouped};

    use super::{group_member_pids, proc_comm};

    fn sleep_cmd(secs: &str) -> Command {
        let mut cmd = Command::new("/bin/sleep");
        cmd.arg(secs)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        cmd
    }

    fn close_deadline() -> Instant {
        Instant::now() + Duration::from_secs(15)
    }

    fn body_two_groups_do_not_disturb_each_other() {
        let mut first = spawn_grouped(&mut sleep_cmd("60")).expect("spawn first sleeper");
        let mut second = spawn_grouped(&mut sleep_cmd("60")).expect("spawn second sleeper");
        assert!(
            first.id_for_words() > 1 && second.id_for_words() > 1,
            "refuse degenerate ids"
        );
        assert_ne!(
            first.id_for_words(),
            second.id_for_words(),
            "distinct group leaders"
        );
        std::thread::sleep(Duration::from_millis(300));
        let first_members = group_member_pids(first.id_for_words());
        let second_members = group_member_pids(second.id_for_words());
        assert!(
            first_members.contains(&first.id_for_words()),
            "{first_members:?}"
        );
        assert!(
            second_members.contains(&second.id_for_words()),
            "{second_members:?}"
        );
        assert!(
            !first_members.contains(&second.id_for_words()),
            "{first_members:?}"
        );
        assert!(
            !second_members.contains(&first.id_for_words()),
            "{second_members:?}"
        );
        // End the second group while its leader is still our unreaped
        // child; reap last, through the close itself.
        let report = close_group_graceful(&mut second, close_deadline(), Duration::from_secs(1))
            .expect("close second group");
        assert_eq!(report.scope, Some(KillScope::Group));
        // The first group is untouched: leader alive, membership unchanged,
        // and the closed group names no members any more.
        assert!(
            !grouped_root_exited(&mut first).expect("poll first"),
            "first leader still runs"
        );
        let again = group_member_pids(first.id_for_words());
        assert!(again.contains(&first.id_for_words()), "{again:?}");
        assert!(!again.contains(&second.id_for_words()), "{again:?}");
        assert!(group_member_pids(second.id_for_words()).is_empty());
        assert!(proc_comm(first.id_for_words()).is_some());
        close_group_graceful(&mut first, close_deadline(), Duration::from_secs(1))
            .expect("close first group");
        assert!(group_member_pids(first.id_for_words()).is_empty());
    }

    fn body_group_kill_reaches_grandchildren() {
        let mut shell = spawn_grouped(
            Command::new("/bin/sh")
                .arg("-c")
                .arg("sleep 60")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null()),
        )
        .expect("spawn shell");
        assert!(shell.id_for_words() > 1, "refuse degenerate ids");
        let start = Instant::now();
        let members = loop {
            let members = group_member_pids(shell.id_for_words());
            if members.len() >= 2 || start.elapsed() > Duration::from_secs(10) {
                break members;
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        assert!(
            members.len() >= 2 && members.contains(&shell.id_for_words()),
            "shell plus its sleep child: {members:?}"
        );
        let report = close_group_graceful(&mut shell, close_deadline(), Duration::from_secs(1))
            .expect("close shell group");
        assert_eq!(report.scope, Some(KillScope::Group));
        assert!(
            group_member_pids(shell.id_for_words()).is_empty(),
            "no leftover group members are left behind to be named"
        );
    }

    /// Run `body` in a pid space of its own when bubblewrap works (the
    /// test binary re-executes this one test with `PERF_GROUP_REEXEC=1`),
    /// else in place. Both paths run the same assertions; nothing is
    /// skipped.
    fn run_isolated(body: fn(), test: &str) {
        if std::env::var("PERF_GROUP_REEXEC").as_deref() == Ok("1") {
            body();
            return;
        }
        let reexec = |exe: &std::path::Path, path: &str| {
            Command::new("bwrap")
                .args([
                    "--unshare-pid",
                    "--die-with-parent",
                    "--ro-bind",
                    "/",
                    "/",
                    "--proc",
                    "/proc",
                    "--dev",
                    "/dev",
                ])
                .arg(exe)
                .arg(path)
                .arg("--exact")
                .arg("--nocapture")
                .env("PERF_GROUP_REEXEC", "1")
                .output()
        };
        let exe = std::env::current_exe().expect("current test exe");
        let here = module_path!();
        let path = format!(
            "{}::{test}",
            here.split_once("::").map(|(_, rest)| rest).unwrap_or(here)
        );
        let usable = Command::new("bwrap")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success());
        if usable {
            match reexec(&exe, &path) {
                // The re-exec must run exactly this one test: a wrong test
                // path would exit 0 with "0 passed", a silent false pass.
                Ok(out)
                    if out.status.success()
                        && String::from_utf8_lossy(&out.stdout).contains("1 passed") =>
                {
                    return;
                }
                Ok(out) => panic!(
                    "isolated group test failed: {}\nstdout: {}\nstderr: {}",
                    out.status,
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr)
                ),
                Err(error) => eprintln!("bwrap run failed ({error}); running in place"),
            }
        } else {
            eprintln!("bwrap unavailable; running group test in place (same assertions)");
        }
        body();
    }

    #[test]
    fn real_iso_two_grouped_runs_do_not_disturb_each_other() {
        run_isolated(
            body_two_groups_do_not_disturb_each_other,
            "real_iso_two_grouped_runs_do_not_disturb_each_other",
        );
    }

    #[test]
    fn real_iso_group_kill_reaches_grandchildren() {
        run_isolated(
            body_group_kill_reaches_grandchildren,
            "real_iso_group_kill_reaches_grandchildren",
        );
    }
}

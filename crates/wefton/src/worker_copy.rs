//! Detached preparation of worker seats with large Git histories.

use rustix::fs::{Dir, FileType, Mode, OFlags, fstat, mkdirat, open, openat};
use serde::{Deserialize, Serialize};
use std::fs::{File, TryLockError};
use std::io::{self, ErrorKind};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::FileExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use wefton_foundation::core_error::{ErrorCode, WeftonError};

const ROOT: &str = ".wefton-seat-copies";
const CHILD_ENV: &str = "WEFTON_SEAT_COPY_CHILD";
const DIR_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);
const FILE_FLAGS: OFlags = OFlags::RDWR
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC)
    .union(OFlags::NONBLOCK);
const RECORD_BYTES: usize = 2048;
const COPY: u8 = 1;
const READY: u8 = 2;
const FAILED: u8 = 3;

pub(crate) struct Seat {
    pub(crate) intent: String,
    pub(crate) project: String,
    pub(crate) name: String,
    pub(crate) actor: String,
    pub(crate) request_id: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct Record {
    project: String,
    name: String,
    request_id: String,
    intent: String,
}

fn failed(error: impl std::fmt::Display) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: format!("Could not start the worker copy / 無法開始製作工人副本: {error}"),
        details: Default::default(),
    }
}

fn root(data: &Path, create: bool) -> io::Result<OwnedFd> {
    let data = open(data, DIR_FLAGS, Mode::empty())?;
    if create {
        match mkdirat(&data, ROOT, Mode::RWXU) {
            Ok(()) | Err(rustix::io::Errno::EXIST) => {}
            Err(error) => return Err(error.into()),
        }
    }
    let root = openat(&data, ROOT, DIR_FLAGS, Mode::empty())?;
    let stat = fstat(&root)?;
    if stat.st_mode & 0o077 != 0 {
        return Err(io::Error::from(ErrorKind::PermissionDenied));
    }
    Ok(root)
}

fn record_name(project: &str, seat: &str) -> String {
    let key = format!("{project}\0{}", seat.to_ascii_lowercase());
    wefton_foundation::sha256_hex::sha256_hex(key.as_bytes())
}

fn read_record(file: &File) -> Option<([u8; 2], Record)> {
    let mut bytes = [0; RECORD_BYTES];
    let len = file.read_at(&mut bytes, 0).ok()?;
    let [phase, percent, rest @ ..] = &bytes[..len] else {
        return None;
    };
    Some(([*phase, *percent], serde_json::from_slice(rest).ok()?))
}

fn regular_file(fd: OwnedFd) -> io::Result<File> {
    let stat = fstat(&fd)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile
        || stat.st_nlink != 1
        || stat.st_mode & 0o077 != 0
    {
        return Err(io::Error::from(ErrorKind::PermissionDenied));
    }
    Ok(fd.into())
}

fn output(record: &Record, phase: &str, percent: u8) -> serde_json::Value {
    serde_json::json!({
        "projectId": record.project,
        "name": record.name,
        "requestId": record.request_id,
        "status": phase,
        "percent": percent
    })
}

/// Queue exactly one process for a named seat. Its stdin owns the same open
/// file description as this lock, so no unprotected gap precedes the copy.
pub(crate) fn start(
    data: &Path,
    seat: Seat,
    args: &[String],
) -> Result<serde_json::Value, WeftonError> {
    let root = root(data, true).map_err(failed)?;
    let name = record_name(&seat.project, &seat.name);
    let fd = openat(
        &root,
        &name,
        FILE_FLAGS | OFlags::CREATE,
        Mode::RUSR | Mode::WUSR,
    )
    .map_err(failed)?;
    let file = regular_file(fd).map_err(failed)?;
    match file.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            let Some(([_, percent], previous)) = read_record(&file) else {
                return Err(failed("the seat is being queued / 正在排入席位"));
            };
            if previous.intent != seat.intent
                || seat
                    .request_id
                    .as_ref()
                    .is_some_and(|id| id != &previous.request_id)
            {
                return Err(failed(
                    "a different request is preparing this seat / 另一個請求正在準備此席位",
                ));
            }
            return Ok(output(&previous, "copying", percent));
        }
        Err(TryLockError::Error(error)) => return Err(failed(error)),
    }
    let previous_id = read_record(&file)
        .filter(|(_, previous)| previous.intent == seat.intent)
        .map(|(_, previous)| previous.request_id);
    let request_id = match (seat.request_id.clone(), previous_id) {
        (Some(id), _) | (None, Some(id)) => id,
        (None, None) => {
            let id = wefton_foundation::core_ids::new_id("req")?;
            wefton_foundation::core_ids::opaque_id_text(&id).to_owned()
        }
    };
    let record = Record {
        project: seat.project,
        name: seat.name,
        request_id,
        intent: seat.intent,
    };
    let mut bytes = vec![COPY, 0];
    serde_json::to_writer(&mut bytes, &record).map_err(failed)?;
    if bytes.len() > RECORD_BYTES {
        return Err(failed("copy request is too large / 副本請求過大"));
    }
    file.write_all_at(&bytes, 0).map_err(failed)?;
    file.set_len(bytes.len() as u64).map_err(failed)?;
    file.sync_data().map_err(failed)?;
    let child = file.try_clone().map_err(failed)?;
    let mut command = Command::new(std::env::current_exe().map_err(failed)?);
    command
        .args(["agent", "spawn"])
        .args(args)
        .arg("--data-dir")
        .arg(data);
    if seat.request_id.is_none() {
        command.args(["--request-id", &record.request_id]);
    }
    if crate::context_defaults::last_flag(args, "--actor").is_none() {
        command.args(["--actor", &seat.actor]);
    }
    if crate::context_defaults::last_flag(args, "--project").is_none() {
        command.args(["--project", &record.project]);
    }
    command
        .env(CHILD_ENV, name)
        .stdin(Stdio::from(child))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    if let Err(error) = command.spawn() {
        let _ = file.write_all_at(&[FAILED], 0);
        return Err(failed(error));
    }
    Ok(output(&record, "copying", 0))
}

pub(crate) struct CopyChild {
    file: File,
    #[cfg(feature = "test-runtime")]
    data: std::path::PathBuf,
}

impl CopyChild {
    pub(crate) fn from_stdin(data: &Path) -> Result<Option<Self>, WeftonError> {
        let Some(name) = std::env::var_os(CHILD_ENV) else {
            return Ok(None);
        };
        let name = name
            .to_str()
            .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or_else(|| failed("invalid copy request / 副本請求無效"))?;
        let stdin = std::io::stdin();
        let file = stdin.as_fd().try_clone_to_owned().map_err(failed)?;
        let named = openat(
            root(data, false).map_err(failed)?,
            name,
            FILE_FLAGS,
            Mode::empty(),
        )
        .map_err(failed)?;
        let (held, named) = (
            fstat(&file).map_err(failed)?,
            fstat(&named).map_err(failed)?,
        );
        if held.st_dev != named.st_dev || held.st_ino != named.st_ino {
            return Err(failed("copy lock changed / 副本鎖定已變更"));
        }
        let file = regular_file(file).map_err(failed)?;
        rustix::io::fcntl_setfd(stdin.as_fd(), rustix::io::FdFlags::CLOEXEC).map_err(failed)?;
        if !matches!(file.try_lock(), Ok(())) {
            return Err(failed("copy lock is unavailable / 無法取得副本鎖定"));
        }
        Ok(Some(Self {
            file,
            #[cfg(feature = "test-runtime")]
            data: data.to_path_buf(),
        }))
    }

    pub(crate) fn run<T>(
        &self,
        mut work: impl FnMut() -> Result<T, WeftonError>,
    ) -> Result<T, WeftonError> {
        let progress = self.file.try_clone().map_err(failed)?;
        #[cfg(feature = "test-runtime")]
        let seam = copy_test_seam(&self.data);
        let result = wefton_process::worktree_git::with_copy_progress(
            move |percent| {
                let _ = progress.write_all_at(&[percent], 1);
                #[cfg(feature = "test-runtime")]
                seam(percent);
            },
            || {
                use std::time::{Duration, Instant};
                let end = Instant::now() + Duration::from_secs(7200);
                loop {
                    let result = work();
                    if !result.as_ref().is_err_and(|error| {
                        matches!(error.details.get("reason"), Some(wefton_foundation::core_error::JsonValue::String(reason)) if reason == "lock_timeout")
                            && error.details.get("retryable")
                            == Some(&wefton_foundation::core_error::JsonValue::Bool(true))
                    }) || Instant::now() >= end
                    {
                        break result;
                    }
                    std::thread::sleep(Duration::from_secs(1));
                }
            },
        );
        let phase = if result.is_ok() { READY } else { FAILED };
        let _ = self.file.write_all_at(&[phase], 0);
        result
    }
}

/// The lock answers whether a process is still preparing the seat.
pub(crate) fn status(data: &Path, project: Option<&str>) -> Vec<serde_json::Value> {
    let Ok(root) = root(data, false) else {
        return Vec::new();
    };
    let Ok(entries) = Dir::read_from(&root) else {
        return Vec::new();
    };
    entries
        .take(4096)
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name();
            if name.to_bytes().len() != 64 {
                return None;
            }
            let file = regular_file(openat(&root, name, FILE_FLAGS, Mode::empty()).ok()?).ok()?;
            let ([phase, percent], record) = read_record(&file)?;
            if project.is_some_and(|project| record.project != project) {
                return None;
            }
            let phase = match (phase, file.try_lock()) {
                (COPY, Err(TryLockError::WouldBlock)) => "copying",
                (COPY | FAILED, Ok(())) => "copy_interrupted",
                _ => return None,
            };
            Some(output(&record, phase, percent))
        })
        .collect()
}

pub(crate) fn inject_status(report: String, data: &Path) -> String {
    let copies = status(data, None);
    if copies.is_empty() {
        return report;
    }
    let Ok(mut value) = serde_json::from_str::<serde_json::Value>(&report) else {
        return report;
    };
    value["workerCopies"] = copies.into();
    value.to_string()
}

pub(crate) fn status_text(row: &serde_json::Value) -> String {
    let name = row["name"].as_str().unwrap_or_default();
    let percent = row["percent"].as_u64().unwrap_or_default();
    if row["status"] == "copying" {
        format!("{name}: copying, {percent} % / 正在複製，{percent} %")
    } else {
        format!("{name}: copy interrupted / 複製已中斷")
    }
}

fn packed_objects(folder: &OwnedFd, name: &std::ffi::CStr) -> Option<usize> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let file = File::from(openat(folder, name, flags, Mode::empty()).ok()?);
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut header = [0_u8; 12];
    file.read_exact_at(&mut header, 0).ok()?;
    if &header[..4] != b"PACK" {
        return None;
    }
    usize::try_from(u32::from_be_bytes(header[8..].try_into().ok()?)).ok()
}

/// Avoid a full directory walk in the foreground. A linked repository, a
/// large pack, or a store with many objects uses the detached path.
pub(crate) fn large_history(repo: &Path) -> bool {
    const BYTES: u64 = 128 << 20;
    const ENTRIES: usize = 4096;
    let Ok(repo) = open(repo, DIR_FLAGS, Mode::empty()) else {
        return false;
    };
    let git = match openat(&repo, ".git", DIR_FLAGS, Mode::empty()) {
        Ok(git) => git,
        Err(rustix::io::Errno::NOENT) => return false,
        Err(_) => return true,
    };
    let Ok(objects) = openat(&git, "objects", DIR_FLAGS, Mode::empty()) else {
        return true;
    };
    let mut bytes = 0_u64;
    let mut file_count = 0_usize;
    let mut object_count = 0_usize;
    let Ok(entries) = Dir::read_from(&objects) else {
        return true;
    };
    for entry in entries.take(ENTRIES) {
        let Ok(entry) = entry else {
            return true;
        };
        let name = entry.file_name();
        let leaf = name.to_bytes();
        if !(leaf == b"pack" || leaf.len() == 2 && leaf.iter().all(u8::is_ascii_hexdigit)) {
            continue;
        }
        let Ok(folder) = openat(&objects, name, DIR_FLAGS, Mode::empty()) else {
            return true;
        };
        let Ok(entries) = Dir::read_from(&folder) else {
            return true;
        };
        for entry in entries.take(ENTRIES) {
            let Ok(entry) = entry else {
                return true;
            };
            if matches!(entry.file_name().to_bytes(), b"." | b"..") {
                continue;
            }
            let flags = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let stat = openat(&folder, entry.file_name(), flags, Mode::empty())
                .and_then(|file| fstat(&file));
            bytes = bytes.saturating_add(stat.ok().map_or(0, |stat| stat.st_size.max(0) as u64));
            file_count += 1;
            if entry.file_name().to_bytes().ends_with(b".pack") {
                let Some(objects) = packed_objects(&folder, entry.file_name()) else {
                    return true;
                };
                object_count = object_count.saturating_add(objects);
            }
            if bytes >= BYTES || object_count >= ENTRIES || file_count >= ENTRIES - 2 {
                return true;
            }
        }
    }
    false
}

#[cfg(feature = "test-runtime")]
fn copy_test_seam(data: &Path) -> impl Fn(u8) + use<> {
    let mode = std::env::var("WEFTON_TEST_WORKER_COPY").ok();
    let release = data.join("test-release-worker-copy");
    let seen = std::cell::Cell::new(false);
    move |percent| {
        if mode.as_deref() == Some("publish") {
            if percent == 100 {
                std::process::exit(86);
            }
            return;
        }
        if percent == 0 || seen.replace(true) {
            return;
        }
        match mode.as_deref() {
            Some("interrupt") => std::process::exit(86),
            Some("hold") => {
                let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
                while !release.is_file() && std::time::Instant::now() < end {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
            }
            _ => {}
        }
    }
}

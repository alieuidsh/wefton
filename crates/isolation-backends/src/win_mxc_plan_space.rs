use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};
use wefton_contracts::child_env::ChildEnvironment;
use wefton_contracts::platform_records::BackendSpawnRequest;
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_process::win_process::{self, JobObject};
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
};

use crate::win_mxc_os as os;
use crate::win_mxc_plan::{self as plan, StagedWindowsLogin, refusal};

static QUARANTINED_LOGINS: Mutex<Vec<StagedWindowsLogin>> = Mutex::new(Vec::new());

fn denied(reason: &'static str) -> WeftonError {
    refusal(
        ErrorCode::Forbidden,
        reason,
        "checked Windows launch space unavailable",
    )
}

fn parse_memory_bytes(raw: &str) -> Option<u64> {
    let (digits, unit) = match raw.as_bytes().last() {
        Some(b'b' | b'B') => (&raw[..raw.len() - 1], 1u64),
        Some(b'k' | b'K') => (&raw[..raw.len() - 1], 1024u64),
        Some(b'm' | b'M') => (&raw[..raw.len() - 1], 1024u64.pow(2)),
        Some(b'g' | b'G') => (&raw[..raw.len() - 1], 1024u64.pow(3)),
        _ => (raw, 1u64),
    };
    if digits.is_empty() || digits.len() > 5 || digits.starts_with('0') {
        return None;
    }
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<u64>().ok()?.checked_mul(unit)
}

pub(crate) fn effective_job_memory_bytes(request: &BackendSpawnRequest) -> u64 {
    let role_key = match request.policy.role.as_str() {
        "reviewer" | "dispatcher" | "integrator" => "reviewer",
        _ => "worker",
    };
    let fallback = win_process::job_memory_for_role(request.policy.role.as_str());
    request
        .policy
        .effective_limits
        .get("memory")
        .and_then(|value| match value {
            wefton_foundation::core_error::JsonValue::Object(map) => map.get(role_key),
            _ => None,
        })
        .and_then(|value| match value {
            wefton_foundation::core_error::JsonValue::String(text) => parse_memory_bytes(text),
            _ => None,
        })
        .filter(|bytes| {
            (*bytes >= win_process::JobLimits::MEMORY_FLOOR_BYTES)
                && (*bytes <= win_process::JobLimits::MEMORY_CEILING_BYTES)
        })
        .unwrap_or(fallback)
}

fn no_reparse(metadata: &std::fs::Metadata) -> bool {
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0
}

pub(crate) struct PinnedImage {
    path: PathBuf,
    pub(super) file: File,
    _parents: Vec<File>,
}

impl PinnedImage {
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

pub(crate) fn stage_helper_image(
    data_root: &Path,
    source: &Path,
    digest: &str,
    end: Instant,
) -> Result<Option<PinnedImage>, WeftonError> {
    if image_cache::inside(data_root, source) {
        return Ok(None);
    }
    image_cache::cached_image(data_root, digest, source, digest, end).map(Some)
}

fn open_image(path: &Path, end: Instant) -> Result<PinnedImage, WeftonError> {
    let refuse = || denied("windows_image_unverified");
    if !path.is_absolute() {
        return Err(refuse());
    }
    let ancestors = path.ancestors().skip(1).collect::<Vec<_>>();
    let mut parents = Vec::with_capacity(ancestors.len());
    for ancestor in ancestors.into_iter().rev() {
        if Instant::now() >= end {
            return Err(refuse());
        }
        let parent = OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES.0)
            .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE).0)
            .custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).0)
            .open(ancestor)
            .map_err(|_| refuse())?;
        if !parent
            .metadata()
            .is_ok_and(|meta| meta.is_dir() && no_reparse(&meta))
        {
            return Err(refuse());
        }
        parents.push(parent);
    }
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)
        .map_err(|_| refuse())?;
    if !file
        .metadata()
        .is_ok_and(|meta| meta.is_file() && no_reparse(&meta))
    {
        return Err(refuse());
    }
    Ok(PinnedImage {
        path: path.to_path_buf(),
        file,
        _parents: parents,
    })
}

/// The identity of an open image: volume, file index, size, last-write and change times. A
/// recorded digest is reused only while all of them are unchanged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ImageIdentity {
    volume: u32,
    index: u64,
    size: u64,
    written: i64,
    changed: i64,
}

#[allow(unsafe_code)]
fn image_identity(file: &File) -> Option<ImageIdentity> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_BASIC_INFO, FileBasicInfo, GetFileInformationByHandle,
        GetFileInformationByHandleEx,
    };
    let handle = HANDLE(file.as_raw_handle());
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: `file` stays open for the call and `info` is a valid out-pointer.
    unsafe { GetFileInformationByHandle(handle, &mut info) }.ok()?;
    let mut basic = FILE_BASIC_INFO::default();
    // SAFETY: `file` stays open; `basic` is a live value of the size passed.
    unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileBasicInfo,
            std::ptr::addr_of_mut!(basic).cast(),
            std::mem::size_of::<FILE_BASIC_INFO>() as u32,
        )
    }
    .ok()?;
    Some(ImageIdentity {
        volume: info.dwVolumeSerialNumber,
        index: (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
        size: (u64::from(info.nFileSizeHigh) << 32) | u64::from(info.nFileSizeLow),
        written: basic.LastWriteTime,
        changed: basic.ChangeTime,
    })
}

/// Recorded image digests in the owner-only control folder: `<digest> <identity> <path>` per
/// line. A warm launch reuses a digest whose path and identity match and hashes nothing; a
/// changed identity hashes again. The file is a cache: losing it only costs one hash.
const IMAGE_RECORD_FILE: &str = "image-identities";
const IMAGE_RECORD_MAX_LINES: usize = 64;

struct ImageRecords {
    file: Option<PathBuf>,
    lines: Vec<String>,
    changed: bool,
}

impl ImageRecords {
    fn load(data_dir: &str) -> Self {
        let control = Path::new(data_dir).join("control");
        if data_dir.is_empty() || !control.is_dir() {
            return Self {
                file: None,
                lines: Vec::new(),
                changed: false,
            };
        }
        let file = control.join(IMAGE_RECORD_FILE);
        let lines = std::fs::read_to_string(&file)
            .map(|text| {
                text.lines()
                    .take(IMAGE_RECORD_MAX_LINES)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        Self {
            file: Some(file),
            lines,
            changed: false,
        }
    }

    fn line(path: &Path, identity: &ImageIdentity, digest: &str) -> String {
        format!(
            "{digest} {:08x} {:016x} {} {} {} {}",
            identity.volume,
            identity.index,
            identity.size,
            identity.written,
            identity.changed,
            path.display()
        )
    }

    fn path_of(line: &str) -> Option<&str> {
        line.splitn(7, ' ').nth(6)
    }

    /// Whether this path was recorded before with another identity.
    fn record(&mut self, path: &Path, line: String) {
        let shown = path.display().to_string();
        self.lines
            .retain(|known| Self::path_of(known) != Some(shown.as_str()));
        self.lines.push(line);
        while self.lines.len() > IMAGE_RECORD_MAX_LINES {
            self.lines.remove(0);
        }
        self.changed = true;
    }

    fn save(&self) {
        let (Some(file), true) = (&self.file, self.changed) else {
            return;
        };
        let temp = file.with_extension("new");
        let mut text = self.lines.join("\n");
        text.push('\n');
        if std::fs::write(&temp, text).is_ok() && std::fs::rename(&temp, file).is_err() {
            let _ = std::fs::remove_file(&temp);
        }
    }
}

/// Every recorded runtime image whose file no longer matches its record, as `(path, reason)`:
/// `runtime_identity_changed` when its identity or its bytes differ, `runtime_image_missing`
/// when it cannot be opened. Hashes each file in full and writes nothing.
pub(super) fn image_record_drift(data_dir: &str, end: Instant) -> Vec<(String, &'static str)> {
    let records = ImageRecords::load(data_dir);
    let mut drift = Vec::new();
    for line in &records.lines {
        let (Some(digest), Some(path)) = (line.split(' ').next(), ImageRecords::path_of(line))
        else {
            continue;
        };
        let image_path = PathBuf::from(path);
        let reason = match open_image(&image_path, end) {
            Err(_) => Some("runtime_image_missing"),
            Ok(mut image) => {
                let same = image_identity(&image.file)
                    .is_some_and(|id| ImageRecords::line(&image_path, &id, digest) == *line);
                let bytes =
                    same && image_digest(&mut image.file, None, end).is_ok_and(|now| now == digest);
                (!bytes).then_some("runtime_identity_changed")
            }
        };
        if let Some(reason) = reason {
            drift.push((path.to_owned(), reason));
        }
    }
    drift
}

thread_local! {
    /// Bytes this thread hashed while pinning images (a launch counter for tests).
    static HASHED_IMAGE_BYTES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

fn pin_image(
    path: &Path,
    digest: &str,
    end: Instant,
    records: &mut ImageRecords,
) -> Result<PinnedImage, WeftonError> {
    let refuse = || denied("windows_image_unverified");
    if digest.len() != 64 {
        return Err(refuse());
    }
    let mut image = open_image(path, end)?;
    // The image stays open without write sharing until the launch ends, so the identity read
    // here is the file the child starts from.
    let line = image_identity(&image.file).map(|id| ImageRecords::line(path, &id, digest));
    if line
        .as_ref()
        .is_some_and(|line| records.lines.iter().any(|known| known == line))
    {
        return Ok(image);
    }
    if image_digest(&mut image.file, None, end)? != digest {
        // Bytes other than the admitted ones: the runtime file changed after admission
        // (recorded by an earlier launch or not). Named, and nothing starts.
        use wefton_foundation::core_error::JsonValue;
        let mut error = denied("runtime_identity_changed");
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        error
            .details
            .insert("field".into(), JsonValue::String(name));
        error
            .details
            .insert("path".into(), JsonValue::String(path.display().to_string()));
        return Err(error);
    }
    if let Some(line) = line {
        records.record(path, line);
    }
    Ok(image)
}

fn image_digest(
    file: &mut File,
    mut copy: Option<&mut File>,
    end: Instant,
) -> Result<String, WeftonError> {
    use sha2::{Digest, Sha256};
    let refuse = || denied("windows_image_unverified");
    let mut hash = Sha256::new();
    let mut buf = [0u8; 32 * 1024];
    let mut total = 0_u64;
    loop {
        if Instant::now() >= end {
            return Err(refuse());
        }
        let n = file.read(&mut buf).map_err(|_| refuse())?;
        if n == 0 {
            break;
        }
        total += n as u64;
        HASHED_IMAGE_BYTES.with(|bytes| bytes.set(bytes.get() + n as u64));
        if total > 512 * 1024 * 1024 {
            return Err(refuse());
        }
        if let Some(destination) = copy.as_mut() {
            destination.write_all(&buf[..n]).map_err(|_| refuse())?;
        }
        hash.update(&buf[..n]);
    }
    Ok(hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

#[path = "win_image_cache.rs"]
mod image_cache;

/// The launch's program, argv and pinned images. An image outside the data
/// root (a CLI installed under the user's profile, say) runs from its
/// verified copy in the data root's image cache, so the agent token is only
/// granted objects the data root owns; program and argv then name the copy.
/// A Node launcher outside the data root is refused: its script needs its
/// whole package folder, which cannot be granted.
pub(super) fn stage_recipe(
    request: &BackendSpawnRequest,
    program: String,
    argv: Vec<String>,
    end: Instant,
) -> Result<(String, Vec<String>, Vec<PinnedImage>), WeftonError> {
    let evidence = request.policy.version_evidence.as_ref().ok_or_else(|| {
        refusal(
            ErrorCode::Unsupported,
            "windows_containment_unverified",
            "signed executable witness is missing",
        )
    })?;
    let data_root = Path::new(&request.scope.data_dir_identity);
    let group = evidence.binary_hash.as_str();
    let mut sources = vec![(program.clone(), evidence.binary_hash.clone())];
    for asset in &request.version.asset_identities {
        let (digest, path) = asset
            .split_once(':')
            .ok_or_else(|| denied("windows_image_unverified"))?;
        sources.push((path.to_owned(), digest.to_owned()));
    }
    let outside = |path: &str| !image_cache::inside(data_root, Path::new(path));
    if outside(&program)
        && Path::new(&program)
            .file_stem()
            .is_some_and(|stem| stem.eq_ignore_ascii_case("node"))
    {
        return Err(refusal(
            ErrorCode::Forbidden,
            "image_node_launcher_outside",
            &format!(
                "the admitted Codex runs through Node ({program}), outside the data folder; admit the native codex.exe with wefton setup --runtime openai.codex --runtime-binary <codex.exe> / 已核准的 Codex 經由資料夾外的 Node（{program}）執行；請以 wefton setup --runtime openai.codex --runtime-binary <codex.exe> 核准原生 codex.exe"
            ),
        ));
    }
    let mut records = ImageRecords::load(&request.scope.data_dir_identity);
    let mut renamed: Vec<(String, String)> = Vec::new();
    let mut pins = Vec::with_capacity(sources.len());
    for (path, digest) in &sources {
        if outside(path) {
            let image = image_cache::cached_image(data_root, group, Path::new(path), digest, end)?;
            renamed.push((path.clone(), image.path.to_string_lossy().into_owned()));
            pins.push(image);
        } else {
            pins.push(pin_image(Path::new(path), digest, end, &mut records)?);
        }
    }
    records.save();
    if renamed.is_empty() {
        return Ok((program, argv, pins));
    }
    image_cache::settle_runtime(data_root, &request.runtime_id, group);
    let staged = |text: String| {
        renamed
            .iter()
            .find(|(from, _)| *from == text)
            .map(|(_, to)| to.clone())
            .unwrap_or(text)
    };
    let argv = argv.into_iter().map(staged).collect();
    Ok((staged(program), argv, pins))
}

pub(super) fn pin_recipe(
    request: &BackendSpawnRequest,
    program: &str,
    end: Instant,
) -> Result<Vec<PinnedImage>, WeftonError> {
    let evidence = request.policy.version_evidence.as_ref().ok_or_else(|| {
        refusal(
            ErrorCode::Unsupported,
            "windows_containment_unverified",
            "signed executable witness is missing",
        )
    })?;
    let mut records = ImageRecords::load(&request.scope.data_dir_identity);
    let mut pins = vec![pin_image(
        Path::new(program),
        &evidence.binary_hash,
        end,
        &mut records,
    )?];
    for asset in &request.version.asset_identities {
        let (digest, path) = asset
            .split_once(':')
            .ok_or_else(|| denied("windows_image_unverified"))?;
        pins.push(pin_image(Path::new(path), digest, end, &mut records)?);
    }
    records.save();
    Ok(pins)
}

fn volume_and_footprint(
    roots: &[PathBuf],
    identities: &[os::ObjectIdentity],
    end: Instant,
) -> Result<(), WeftonError> {
    let caps = plan::order_caps();
    // Names the step and the object the sample could not confirm.
    let uncertain = |step: &str, path: &Path| {
        let mut error = denied("windows_disk_sample_unconfirmed");
        error.details.insert(
            "unconfirmed_step".into(),
            wefton_foundation::core_error::JsonValue::String(step.into()),
        );
        error.details.insert(
            "refused_path".into(),
            wefton_foundation::core_error::JsonValue::String(path.display().to_string()),
        );
        error
    };
    for (root, expected) in roots.iter().zip(identities) {
        if Instant::now() >= end {
            return Err(uncertain("deadline", root));
        }
        if os::capture_identity(root).as_ref().ok() != Some(expected) {
            return Err(uncertain("root_identity", root));
        }
    }
    let report = os::check_writable_roots_free_space(roots, caps.disk_free_floor_bytes)?;
    if report.roots.iter().any(|root| !root.meets_reserve) {
        return Err(denied("windows_disk_floor"));
    }
    let mut budget = caps.run_root_allowance_bytes;
    let mut pending = roots.to_vec();
    let first = roots.first().cloned().unwrap_or_default();
    for _ in 0..100_000 {
        let Some(path) = pending.pop() else {
            return Ok(());
        };
        if Instant::now() >= end {
            return Err(uncertain("deadline", &path));
        }
        // An entry below a root gone by the time it is read (lock, journal, delete-pending) is
        // skipped; a gone root or an entry that stays unreadable leaves the sample unconfirmed.
        let is_root = roots.contains(&path);
        let Some(meta) = settle(&path, is_root, end, || std::fs::symlink_metadata(&path))
            .map_err(|()| uncertain("metadata", &path))?
        else {
            continue;
        };
        if !no_reparse(&meta) {
            return Err(uncertain("reparse_point", &path));
        }
        if meta.is_dir() {
            let Some(entries) = settle(&path, is_root, end, || std::fs::read_dir(&path))
                .map_err(|()| uncertain("list", &path))?
            else {
                continue;
            };
            for entry in entries {
                if pending.len() >= 100_000 {
                    return Err(uncertain("entry_cap", &path));
                }
                if Instant::now() >= end {
                    return Err(uncertain("deadline", &path));
                }
                match entry {
                    Ok(entry) => pending.push(entry.path()),
                    Err(_) if !is_root && gone(&path, end) => break,
                    Err(_) => return Err(uncertain("list", &path)),
                }
            }
        } else if meta.is_file() {
            budget = budget
                .checked_sub(meta.len())
                .ok_or_else(|| denied("windows_disk_allowance"))?;
        } else {
            return Err(uncertain("object_type", &path));
        }
    }
    Err(uncertain("entry_cap", &first))
}

/// `read` on an entry of a live tree. `Ok(None)`: the entry (never a root) went away while it
/// was read. A transient error on an entry is retried a few times within `end`.
fn settle<T>(
    path: &Path,
    is_root: bool,
    end: Instant,
    read: impl Fn() -> std::io::Result<T>,
) -> Result<Option<T>, ()> {
    for attempt in 0..5 {
        match read() {
            Ok(value) => return Ok(Some(value)),
            Err(_) if is_root => return Err(()),
            Err(_) if gone(path, end) => return Ok(None),
            Err(_) if attempt < 4 && Instant::now() < end => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => return Err(()),
        }
    }
    Err(())
}

/// Whether `path` no longer exists (a pending delete is given a moment to finish).
fn gone(path: &Path, end: Instant) -> bool {
    for _ in 0..5 {
        match std::fs::symlink_metadata(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return true,
            Ok(_) => return false,
            Err(_) if Instant::now() < end => std::thread::sleep(Duration::from_millis(10)),
            Err(_) => return false,
        }
    }
    false
}

struct Monitor {
    failed: Arc<AtomicBool>,
    stop: mpsc::Sender<()>,
    done: mpsc::Receiver<()>,
}

impl Monitor {
    fn arm(
        job: &JobObject,
        writable: Vec<os::SpaceRoot>,
        launch_end: Instant,
        turn_end: Instant,
    ) -> Result<Self, WeftonError> {
        let (roots, identities): (Vec<_>, Vec<_>) = writable
            .into_iter()
            .map(|root| (root.path, root.identity))
            .unzip();
        volume_and_footprint(&roots, &identities, launch_end)?;
        let job = win_process::duplicate_job(job)?;
        let (stop, cancel) = mpsc::channel();
        let (finished, done) = mpsc::channel();
        let failed = Arc::new(AtomicBool::new(false));
        let fault = failed.clone();
        let interval = Duration::from_millis(plan::order_caps().disk_sample_ms);
        std::thread::Builder::new()
            .name("wefton-windows-space".into())
            .spawn(move || {
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    loop {
                        let delay =
                            interval.min(turn_end.saturating_duration_since(Instant::now()));
                        if cancel.recv_timeout(delay) != Err(mpsc::RecvTimeoutError::Timeout) {
                            return true;
                        }
                        if Instant::now() >= turn_end
                            || volume_and_footprint(&roots, &identities, Instant::now() + interval)
                                .is_err()
                        {
                            return false;
                        }
                    }
                }));
                if !matches!(outcome, Ok(true)) {
                    fault.store(true, Ordering::Release);
                    let _ =
                        win_process::terminate_job(&job, Instant::now() + Duration::from_secs(5));
                }
                drop(job);
                let _ = finished.send(());
            })
            .map_err(|_| denied("windows_disk_monitor_unavailable"))?;
        Ok(Self { failed, stop, done })
    }
}

pub(super) enum NativeCredential {
    Codex(Box<StagedWindowsLogin>, PathBuf),
    Muse(wefton_transports::windows_login::ProtectedSecret),
}

/// One agent launch under a restricted token: its job, the token plan (the agent's SIDs from
/// the install's SID ledger), its space folders, the red list held for the job's life, and the
/// disk monitor. No access entry is written per launch except the red-list hold: the agent's
/// grants are ledger rows written once, at its first launch.
pub(super) struct NativeSpace {
    pub(super) job: JobObject,
    owned_job: Option<JobObject>,
    pub(super) plan: win_process::RestrictedTokenPlan,
    pub(super) cwd: PathBuf,
    /// Who the launch's commits are by; the host sets it before the
    /// environment is composed.
    pub(super) identity: wefton_execution_ports::git_identity::GitIdentity,
    pub(super) images: Vec<PinnedImage>,
    layout: crate::win_launch_env::SpaceLayout,
    red_list: Option<crate::win_red_list::RedListHold>,
    /// The write-ahead hold on the install's window-station entries; released after the job is
    /// confirmed empty.
    pub(super) window: Option<crate::win_red_list::window_ledger::WindowHold>,
    monitor: Option<Monitor>,
    closed: bool,
    credential: Option<NativeCredential>,
    pub(super) runtime: Option<Arc<win_process::OwnedProcessHandle>>,
    /// The turn's worker channel; dropped when the space closes, which ends its token.
    channel: Option<super::WorkerChannelLease>,
    pub(super) phases: String,
}

pub(super) struct LaunchBounds {
    pub(super) launch_end: Instant,
    pub(super) turn_end: Instant,
    pub(super) cpu_rate: u32,
}

fn grant(path: PathBuf, access: os::AccessClass) -> Result<os::SpaceRoot, WeftonError> {
    Ok(os::SpaceRoot {
        identity: os::capture_identity(&path)?,
        path,
        access,
    })
}

pub(super) fn policy_grants(
    request: &BackendSpawnRequest,
) -> Result<Vec<os::SpaceRoot>, WeftonError> {
    crate::win_paths::map_native_paths(&request.policy)?
        .into_iter()
        .map(|item| {
            use crate::win_paths::{GrantedAccess, LogicalAlias};
            let access = match (&item.alias, item.access) {
                (_, GrantedAccess::ReadOnly) => os::AccessClass::ReadOnly,
                (LogicalAlias::Work, GrantedAccess::Writable)
                    if request.policy.role == "worker" =>
                {
                    os::AccessClass::ReadWriteRootTraverse
                }
                (_, GrantedAccess::Writable) => os::AccessClass::ReadWrite,
            };
            grant(item.native_path, access)
        })
        .collect()
}

pub(super) fn image_grants(images: &[PinnedImage]) -> Result<Vec<os::SpaceRoot>, WeftonError> {
    images
        .iter()
        .map(|image| grant(image.path.clone(), os::AccessClass::ReadExecuteEa))
        .collect()
}

fn writable(access: os::AccessClass) -> bool {
    matches!(
        access,
        os::AccessClass::ReadWrite | os::AccessClass::ReadWriteRootTraverse
    )
}

/// The restricted token has no network boundary: the network is open, so a policy that asks
/// for no network or for an allowlist cannot be enforced and is refused.
fn check_network(request: &BackendSpawnRequest) -> Result<(), WeftonError> {
    use wefton_contracts::platform_policy_records::NetworkMode;
    match request.policy.network.mode {
        NetworkMode::Full => Ok(()),
        NetworkMode::None | NetworkMode::Allowlist => Err(refusal(
            ErrorCode::Unsupported,
            "network_enforcement_unavailable",
            NetworkMode::WINDOWS_FULL_ONLY,
        )),
    }
}

/// Elapsed time per preparation phase, for refusals.
struct PhaseClock {
    last: Instant,
    phases: Vec<(&'static str, u128)>,
}

impl PhaseClock {
    fn new() -> Self {
        Self {
            last: Instant::now(),
            phases: Vec::new(),
        }
    }

    fn mark(&mut self, phase: &'static str) {
        let now = Instant::now();
        self.phases
            .push((phase, now.duration_since(self.last).as_millis()));
        self.last = now;
    }

    fn text(&self) -> String {
        self.phases
            .iter()
            .map(|(phase, ms)| format!("{phase}:{ms}"))
            .collect::<Vec<_>>()
            .join(",")
    }
}

struct NoProgress;

impl crate::win_rt_acl::ops::AclProgress for NoProgress {
    fn intent_durable(&mut self, _row: &crate::win_rt_acl::LedgerRow) {}
}

fn owner_homes() -> Vec<String> {
    std::env::var("USERPROFILE")
        .ok()
        .filter(|home| !home.is_empty())
        .into_iter()
        .collect()
}

fn scratch_error(path: &Path, error: WeftonError) -> WeftonError {
    use wefton_foundation::core_error::JsonValue;
    let busy = error.details.get("reason")
        == Some(&JsonValue::String("windows_space_scratch_busy".into()));
    let (reason, action) = if busy {
        (
            "windows_space_scratch_busy",
            "Wait for the earlier turn to exit and retry.",
        )
    } else {
        (
            "windows_space_scratch_unavailable",
            "Check this directory for mounts, permissions or disk space, then retry the turn.",
        )
    };
    let mut error = refusal(
        error.code,
        reason,
        &format!(
            "Windows temp directory {}: {}. {action}",
            path.display(),
            error.message
        ),
    );
    error.details.insert(
        "path".into(),
        JsonValue::String(path.to_string_lossy().into_owned()),
    );
    error
}

impl NativeSpace {
    /// Prepares the space; a refusal names how long each preparation phase took
    /// (`phase_ms`), so a launch that runs out of time shows where the time went.
    pub(super) fn prepare(
        request: &BackendSpawnRequest,
        images: Vec<PinnedImage>,
        credential: NativeCredential,
        bounds: LaunchBounds,
        worker_channel: Option<&super::WorkerChannelOpen>,
    ) -> Result<Self, WeftonError> {
        let mut clock = PhaseClock::new();
        Self::prepare_timed(
            request,
            images,
            credential,
            bounds,
            worker_channel,
            &mut clock,
        )
        .map_err(|mut error| {
            clock.mark("refused");
            error.details.insert(
                "phase_ms".into(),
                wefton_foundation::core_error::JsonValue::String(clock.text()),
            );
            error
        })
    }

    fn prepare_timed(
        request: &BackendSpawnRequest,
        images: Vec<PinnedImage>,
        credential: NativeCredential,
        bounds: LaunchBounds,
        worker_channel: Option<&super::WorkerChannelOpen>,
        clock: &mut PhaseClock,
    ) -> Result<Self, WeftonError> {
        use crate::win_rt_acl::ops::{GrantAccess, LaunchGrant};
        let LaunchBounds {
            launch_end: end,
            turn_end,
            cpu_rate,
        } = bounds;
        check_network(request)?;
        let mapped = policy_grants(request)?;
        let cwd = mapped
            .first()
            .ok_or_else(|| denied("spawn_work_root_unavailable"))?
            .path
            .clone();
        let cwd_text = cwd
            .to_str()
            .ok_or_else(|| denied("spawn_work_root_unavailable"))?;
        let cwd = PathBuf::from(plan::strip_verbatim_prefix(cwd_text));
        let data_root = PathBuf::from(&request.scope.data_dir_identity);
        let agent = request.work.agent_id.as_str();
        let layout = crate::win_launch_env::SpaceLayout::derive(&data_root, agent)?;
        use wefton_state_ports::filesystem::{AcquisitionRequest, FilesystemPort};
        let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&data_root)?;
        let data = fs.checked_path(&data_root, false)?;
        let identity = data
            .identity()
            .ok_or_else(|| denied("windows_space_unverified"))?;
        let caps = plan::order_caps();
        let job_memory_bytes = effective_job_memory_bytes(request);
        let job = win_process::create_space_job(
            &win_process::JobLimits {
                max_active_processes: caps.job_max_processes,
                job_memory_bytes,
                cpu_rate_basis_points: cpu_rate,
            },
            identity.device,
            identity.inode,
            agent,
        )
        .map_err(|error| scratch_error(&layout.tmp, error))?;
        let snapshot = win_process::job_snapshot(&job)?;
        if !snapshot.kill_on_close
            || snapshot.active_processes != 0
            || snapshot.limits.max_active_processes != caps.job_max_processes
            || snapshot.limits.job_memory_bytes != job_memory_bytes
            || !matches!(win_process::job_cpu_rate(&job), Some((flags, observed)) if flags & 5 == 5 && observed == cpu_rate)
        {
            return Err(denied("windows_job_caps_unverified"));
        }
        (|| {
            data.check()?;
            layout.create_all()?;
            let pin = fs.checked_path(&layout.tmp, false)?;
            let identity = pin
                .identity()
                .ok_or_else(|| denied("windows_space_unverified"))?;
            let scratch = fs.acquire(&AcquisitionRequest {
                registered_source: layout.tmp.clone(),
                authorized_identity: identity,
            })?;
            pin.check()?;
            scratch.clear_review_scratch(end)?;
            scratch.close()
        })()
        .map_err(|error| scratch_error(&layout.tmp, error))?;
        let observer = win_process::duplicate_job(&job)?;

        let mut launch_grants = Vec::new();
        let mut writable_roots = Vec::new();
        let mut managed = Vec::new();
        let mut granted = Vec::new();
        for item in &mapped {
            let path = PathBuf::from(plan::strip_verbatim_prefix(
                item.path
                    .to_str()
                    .ok_or_else(|| denied("spawn_work_root_unavailable"))?,
            ));
            let access = if writable(item.access) {
                writable_roots.push(item.clone());
                GrantAccess::Write
            } else {
                GrantAccess::Read
            };
            launch_grants.push(LaunchGrant { path, access });
        }
        if let NativeCredential::Codex(_, home) = &credential {
            let home = PathBuf::from(plan::strip_verbatim_prefix(
                home.to_str()
                    .ok_or_else(|| denied("windows_login_unverified"))?,
            ));
            writable_roots.push(grant(home.clone(), os::AccessClass::ReadWrite)?);
            managed.push(home.clone());
            granted.push(home.clone());
            launch_grants.push(LaunchGrant {
                path: home,
                access: GrantAccess::Write,
            });
        }
        for image in &images {
            granted.push(image.path.clone());
            launch_grants.push(LaunchGrant {
                path: image.path.clone(),
                access: GrantAccess::Execute,
            });
        }
        if Instant::now() >= end {
            return Err(crate::win_mxc_plan::launch_deadline("identity_check"));
        }
        clock.mark("job");
        let converged = crate::win_rt_acl::ops::converge_launch(
            &data_root,
            agent,
            &launch_grants,
            &managed,
            &mut NoProgress,
        )?;
        if Instant::now() >= end {
            return Err(crate::win_mxc_plan::launch_deadline("after_grants"));
        }
        clock.mark("grants");
        let token = win_process::RestrictedTokenPlan::new(
            &converged.agent_sid,
            &converged.environment_sid,
            None,
        )?;
        let window = crate::win_red_list::window_ledger::WindowHold::acquire_until(
            &data_root,
            &converged.environment_sid,
            end,
        )?;
        let channel = match worker_channel {
            Some(open) => open(request, &converged.agent_sid, &job)?,
            None => None,
        };
        clock.mark("window");
        let probe = crate::win_agent_token::AgentTokenProbe::for_agent(
            &converged.agent_sid,
            &converged.environment_sid,
            None,
        )?;
        crate::win_launch_env::ancestor_preflight(&probe, &cwd)?;
        writable_roots.push(grant(layout.root.clone(), os::AccessClass::ReadWrite)?);
        granted.push(layout.root.clone());
        if Instant::now() >= end {
            return Err(crate::win_mxc_plan::launch_deadline("staging"));
        }
        clock.mark("layout");
        let homes = owner_homes();
        let red = crate::red_list_rules::CompiledRedList::compile(&homes, Some(&data_root), None)?;
        let turn = wefton_contracts::usage_records::UsageTurn::from_work(&request.work);
        let red_list = crate::win_red_list::enforce_at(
            &crate::win_red_list::RedListLaunch {
                data_root: data_root.clone(),
                homes,
                scope_roots: mapped.iter().map(|item| item.path.clone()).collect(),
                granted,
                agent_sid: converged.agent_sid.clone(),
                restricting_sids: token.restricting_sids(),
            },
            &red,
            Some(crate::win_red_list::TurnStart::Launches(turn.as_ref())),
            Some(end),
        )?;
        clock.mark(if red_list.shared_roots() > 0 {
            "red_list_shared"
        } else {
            "red_list"
        });
        let mut space = Self {
            job: observer,
            owned_job: Some(job),
            plan: token,
            cwd,
            identity: wefton_execution_ports::git_identity::wefton_identity(agent),
            images,
            layout,
            red_list: Some(red_list),
            window: Some(window),
            monitor: None,
            closed: false,
            credential: Some(credential),
            runtime: None,
            channel,
            phases: String::new(),
        };
        clock.mark("space");
        if Instant::now() >= end {
            return Err(crate::win_mxc_plan::launch_deadline("before_monitor"));
        }
        space.monitor = Some(Monitor::arm(&space.job, writable_roots, end, turn_end)?);
        clock.mark("disk_sample");
        space.phases = clock.text().replace(',', "+");
        Ok(space)
    }

    pub(super) fn ready(&self) -> Result<(), WeftonError> {
        if self.red_list.is_none()
            || self
                .monitor
                .as_ref()
                .is_none_or(|m| m.failed.load(Ordering::Acquire))
        {
            return Err(denied("windows_containment_unverified"));
        }
        Ok(())
    }

    pub(super) fn authorize_login(&self) -> Result<(), WeftonError> {
        match &self.credential {
            Some(NativeCredential::Codex(login, _)) => {
                plan::authorize_staged_windows_launch(login, plan::host_now_utc_secs())
                    .map(|_| ())
                    .map_err(|e| e.to_wefton_error())
            }
            Some(NativeCredential::Muse(_)) => Ok(()),
            None => Err(denied("windows_login_unverified")),
        }
    }

    pub(super) fn environment(&self) -> Result<ChildEnvironment, WeftonError> {
        let root = system_root()?;
        let credential = match &self.credential {
            Some(NativeCredential::Codex(_, home)) => plan::RuntimeCredential::CodexHome(
                home.to_str()
                    .ok_or_else(|| denied("windows_login_unverified"))?
                    .into(),
            ),
            Some(NativeCredential::Muse(key)) => plan::RuntimeCredential::MuseKey(key.clone()),
            None => return Err(denied("windows_login_unverified")),
        };
        let mut env = plan::canonical_runtime_env(&plan::CanonicalEnvSpec {
            comspec: format!(r"{root}\System32\cmd.exe"),
            pathext: ".COM;.EXE;.BAT;.CMD".into(),
            system_path: format!(r"{root}\System32;{root}"),
            system_root: root,
            proxy_url: None,
            credential,
        })?
        .materialize_for_final_spawn();
        let folder = |path: &Path| {
            path.to_str()
                .map(str::to_owned)
                .ok_or_else(|| denied("windows_space_unverified"))
        };
        let mut space = vec![
            ("TEMP", folder(&self.layout.tmp)?),
            ("TMP", folder(&self.layout.tmp)?),
            ("APPDATA", folder(&self.layout.appdata_roaming)?),
            ("LOCALAPPDATA", folder(&self.layout.appdata_local)?),
            ("HOME", folder(&self.layout.home)?),
        ];
        if let Ok(profile) = std::env::var("USERPROFILE")
            && !profile.is_empty()
        {
            space.push(("USERPROFILE", profile));
        }
        // Schannel refuses a restricted caller; the trust roots named here move the runtime to
        // its in-process TLS stack (see `win_tls_roots`).
        let bundle = folder(&crate::win_tls_roots::write_bundle(&self.layout.root)?)?;
        for name in crate::win_tls_roots::BUNDLE_ENV {
            space.push((name, bundle.clone()));
        }
        if let Some(channel) = &self.channel {
            space.extend(
                channel
                    .env
                    .iter()
                    .map(|(name, value)| (name.as_str(), value.clone())),
            );
        }
        for (name, value) in space {
            if env.keys().any(|key| key.eq_ignore_ascii_case(name)) {
                return Err(denied("env_alias_denied"));
            }
            env.insert(name.to_owned(), value);
        }
        // Who commits is the host's to say; git prefers these variables over
        // any config file the agent may have written.
        for (name, value) in wefton_execution_ports::git_identity::launch_env(&self.identity) {
            if env.keys().any(|key| key.eq_ignore_ascii_case(&name)) {
                return Err(denied("env_alias_denied"));
            }
            env.insert(name, value);
        }
        if let Some(channel) = self.channel.as_ref().filter(|c| !c.path_dirs.is_empty()) {
            let key = env
                .keys()
                .find(|key| key.eq_ignore_ascii_case("PATH"))
                .cloned()
                .ok_or_else(|| denied("windows_space_unverified"))?;
            let path = env
                .get_mut(&key)
                .ok_or_else(|| denied("windows_space_unverified"))?;
            for dir in &channel.path_dirs {
                path.push(';');
                path.push_str(dir);
            }
        }
        Ok(env)
    }

    pub(super) fn forget_muse_key(&mut self) {
        if matches!(self.credential, Some(NativeCredential::Muse(_))) {
            self.credential = None;
        }
    }

    pub(super) fn stop(&self, end: Instant) -> Result<(), WeftonError> {
        if win_process::with_retained_close(|| win_process::terminate_job(&self.job, end))?
            != win_process::JobVerification::ActiveProcesses(0)
        {
            return Err(denied("retained_close_unconfirmed"));
        }
        if let Some(runtime) = &self.runtime {
            win_process::wait_process_bounded(runtime, end)
                .map_err(|_| denied("retained_close_unconfirmed"))?;
        }
        Ok(())
    }

    /// Ends the launch: every process of the job is gone first, then the red list is released
    /// (its entries removed, or handed to a running launch of the same agent).
    pub(super) fn close(&mut self, end: Instant) -> Result<(), WeftonError> {
        if self.closed {
            return Ok(());
        }
        self.stop(end)?;
        // Every process of the space is gone: the turn's token ends with its channel.
        self.channel = None;
        if let Some(monitor) = &self.monitor {
            let _ = monitor.stop.send(());
            if !matches!(
                monitor
                    .done
                    .recv_timeout(end.saturating_duration_since(Instant::now())),
                Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected)
            ) {
                return Err(denied("windows_disk_monitor_unconfirmed"));
            }
            self.monitor = None;
        }
        self.owned_job = None;
        // A release that fails keeps the hold: a later close retries it.
        if let Some(hold) = self.red_list.as_mut() {
            hold.try_release()?;
        }
        self.red_list = None;
        if let Some(hold) = self.window.as_mut() {
            hold.try_release()?;
        }
        self.window = None;
        self.closed = true;
        self.credential = None;
        Ok(())
    }
}

impl Drop for NativeSpace {
    fn drop(&mut self) {
        if self.close(Instant::now() + Duration::from_secs(5)).is_err() {
            // The job could not be confirmed empty: keep the red list held. Its ledger record
            // stays, and the next launch or `doctor --fix` removes the entries once this
            // process has ended.
            if let Some(hold) = self.red_list.take() {
                std::mem::forget(hold);
            }
            if let Some(hold) = self.window.take() {
                hold.keep_for_reconcile();
            }
            if let Some(NativeCredential::Codex(login, _)) = self.credential.take() {
                QUARANTINED_LOGINS
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(*login);
            }
        }
    }
}

fn system_root() -> Result<String, WeftonError> {
    win_process::windows_system_root().ok_or_else(|| denied("system_root_unverified"))
}

#[cfg(test)]
mod image_record_tests {
    use super::*;

    fn sha256(bytes: &[u8]) -> String {
        use sha2::{Digest, Sha256};
        Sha256::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    fn hashed() -> u64 {
        HASHED_IMAGE_BYTES.with(std::cell::Cell::get)
    }

    /// A cold pin hashes the image once and records it; a warm pin of the same file hashes
    /// nothing; a file changed after it was recorded is refused by name and starts nothing.
    #[test]
    fn warm_pins_hash_nothing_and_a_changed_image_is_refused_by_name() {
        let root =
            std::env::temp_dir().join(format!("wefton-image-records-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let data = root.join("data");
        std::fs::create_dir_all(data.join("control")).unwrap();
        let image = root.join("tool.exe");
        let bytes = vec![7u8; 256 * 1024];
        std::fs::write(&image, &bytes).unwrap();
        let digest = sha256(&bytes);
        let end = Instant::now() + Duration::from_secs(30);
        let data_text = data.to_str().unwrap();

        let start = hashed();
        let mut records = ImageRecords::load(data_text);
        drop(pin_image(&image, &digest, end, &mut records).expect("cold pin"));
        records.save();
        assert_eq!(
            hashed() - start,
            bytes.len() as u64,
            "a cold pin hashes once"
        );

        let start = hashed();
        let mut records = ImageRecords::load(data_text);
        drop(pin_image(&image, &digest, end, &mut records).expect("warm pin"));
        records.save();
        assert_eq!(hashed() - start, 0, "a warm pin hashes nothing");

        std::fs::write(&image, vec![9u8; 128 * 1024]).unwrap();
        let mut records = ImageRecords::load(data_text);
        let Err(error) = pin_image(&image, &digest, end, &mut records) else {
            panic!("a changed image must be refused");
        };
        assert_eq!(
            error.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "runtime_identity_changed".into()
            ))
        );
        assert_eq!(
            error.details.get("path"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                image.display().to_string()
            ))
        );
        assert_eq!(
            error.details.get("field"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "tool.exe".into()
            ))
        );
        // Doctor's re-check names the changed file, then a missing one; it records nothing.
        let records_file = data.join("control").join(IMAGE_RECORD_FILE);
        let recorded = std::fs::read(&records_file).unwrap();
        assert_eq!(
            image_record_drift(data_text, end),
            vec![(image.display().to_string(), "runtime_identity_changed")]
        );
        std::fs::remove_file(&image).unwrap();
        assert_eq!(
            image_record_drift(data_text, end),
            vec![(image.display().to_string(), "runtime_image_missing")]
        );
        assert_eq!(std::fs::read(&records_file).unwrap(), recorded);
        // Without a control folder nothing is recorded and every pin hashes.
        let mut none = ImageRecords::load("");
        std::fs::write(&image, &bytes).unwrap();
        let start = hashed();
        drop(pin_image(&image, &digest, end, &mut none).expect("pin without records"));
        assert_eq!(hashed() - start, bytes.len() as u64);
        // A file no launch recorded whose bytes are not the admitted ones is named as well.
        let fresh = root.join("fresh.exe");
        std::fs::write(&fresh, vec![5u8; 4096]).unwrap();
        let mut none = ImageRecords::load("");
        let Err(error) = pin_image(&fresh, &digest, end, &mut none) else {
            panic!("bytes other than the admitted ones must be refused");
        };
        assert_eq!(
            error.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "runtime_identity_changed".into()
            ))
        );
        assert_eq!(
            error.details.get("path"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                fresh.display().to_string()
            ))
        );
        std::fs::remove_dir_all(&root).unwrap();
    }
}

#[cfg(test)]
mod disk_sample_tests {
    use super::*;

    /// An entry that disappears between listing and reading (a lock or journal file the agent
    /// removed) is skipped; a missing root still leaves the sample unconfirmed.
    #[test]
    fn a_vanished_entry_is_skipped_and_a_vanished_root_is_not() {
        let root = std::env::temp_dir().join(format!("wefton-disk-sample-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("sub").join("kept.txt"), b"kept").unwrap();
        let identity = os::capture_identity(&root).expect("root identity");
        let end = Instant::now() + Duration::from_secs(30);
        volume_and_footprint(
            std::slice::from_ref(&root),
            std::slice::from_ref(&identity),
            end,
        )
        .expect("a stable tree samples");

        // Churn: create and remove short-lived files while sampling repeatedly.
        let stop = Arc::new(AtomicBool::new(false));
        let churn_stop = stop.clone();
        let churn_dir = root.join("sub");
        let churn = std::thread::spawn(move || {
            let mut n = 0u64;
            while !churn_stop.load(Ordering::Relaxed) {
                let path = churn_dir.join(format!("lock-{n}.tmp"));
                let _ = std::fs::write(&path, b"x");
                let _ = std::fs::remove_file(&path);
                let dir = churn_dir.join(format!("d-{n}"));
                let _ = std::fs::create_dir(&dir);
                let _ = std::fs::remove_dir(&dir);
                n += 1;
            }
        });
        for _ in 0..200 {
            volume_and_footprint(
                std::slice::from_ref(&root),
                std::slice::from_ref(&identity),
                end,
            )
            .expect("entries that vanish mid-walk are skipped");
        }
        stop.store(true, Ordering::Relaxed);
        churn.join().unwrap();

        std::fs::remove_dir_all(&root).unwrap();
        let error = volume_and_footprint(
            std::slice::from_ref(&root),
            std::slice::from_ref(&identity),
            end,
        )
        .expect_err("a missing root is never skipped");
        assert_eq!(
            error.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "windows_disk_sample_unconfirmed".into()
            ))
        );
    }
}

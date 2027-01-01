//! Optional parts of the library, fetched on first use: the ONNX Runtime
//! and the models. The download itself is the program's one verified
//! downloader, handed in through [`PartFetch`]. Without it (inside a
//! sandbox, or in a process that serves an agent's request) nothing is ever
//! downloaded.

pub mod catalog;
mod receipt;
mod unpack;

pub use catalog::{
    AUDIO_MODEL, ENV_CATALOG, EmbedModel, MODEL, Member, ONNXRUNTIME, Part, PartFile, Pooling,
    TEXT_MODEL, VISION_MODEL,
};
pub use receipt::{Checked, check as check_file};

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

/// One file to fetch, resumable, into `stage`.
pub struct PartRequest<'a> {
    pub url: &'a str,
    pub sha256: &'a str,
    pub max_bytes: u64,
    pub redirect: Option<&'a str>,
    pub stage: &'a Path,
}

pub trait PartFetch: Send + Sync {
    /// Returns the path of the verified file inside `request.stage`.
    fn fetch(&self, request: &PartRequest<'_>) -> Result<PathBuf, WeftonError>;
}

/// Receives each line for the person as it is made.
pub type Say = Arc<dyn Fn(&str) + Send + Sync>;

struct Downloader {
    fetch: Arc<dyn PartFetch>,
    say: Say,
}

static DOWNLOADER: RwLock<Option<Downloader>> = RwLock::new(None);
static NOTES: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Allow this process to download parts.
pub fn set_downloader(fetch: Arc<dyn PartFetch>, say: Say) {
    if let Ok(mut slot) = DOWNLOADER.write() {
        *slot = Some(Downloader { fetch, say });
    }
}

/// The lines said since the last call, for the command's own answer.
pub fn take_notes() -> Vec<String> {
    NOTES
        .lock()
        .map(|mut notes| std::mem::take(&mut *notes))
        .unwrap_or_default()
}

fn tell(say: &Say, line: String) {
    say(&line);
    if let Ok(mut notes) = NOTES.lock() {
        notes.push(line);
    }
}

#[cfg(any(not(any(target_os = "linux", windows)), test))]
fn settings_path(data_dir: &Path) -> PathBuf {
    data_dir.join("config").join("embed.json")
}

#[cfg(target_os = "linux")]
fn config_dir(
    root: &wefton_foundation::retention_dir::RetentionDir,
    create: bool,
) -> std::io::Result<Option<wefton_foundation::retention_dir::RetentionDir>> {
    use rustix::fs::{self, AtFlags, Mode, OFlags};
    let opened = fs::openat(
        root.file(),
        "config",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    );
    let file = match opened {
        Ok(fd) => std::fs::File::from(fd),
        Err(rustix::io::Errno::NOENT) => {
            match fs::statat(root.file(), "config", AtFlags::SYMLINK_NOFOLLOW) {
                Err(rustix::io::Errno::NOENT) => {
                    return if create {
                        root.mkdir("config").map(Some)
                    } else {
                        Ok(None)
                    };
                }
                Ok(_) => {
                    return Err(std::io::Error::other(
                        "config link target is unavailable / 設定資料夾連結的目標無法使用",
                    ));
                }
                Err(error) => return Err(error.into()),
            }
        }
        Err(error) => return Err(error.into()),
    };
    let stat = fs::fstat(&file).map_err(std::io::Error::from)?;
    if stat.st_uid != rustix::process::geteuid().as_raw() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "config directory belongs to another user / 設定資料夾屬於其他使用者",
        ));
    }
    wefton_foundation::retention_dir::RetentionDir::from_file(file).map(Some)
}

#[cfg(windows)]
fn windows_config_boundary(
    data_dir: &Path,
    pin: &wefton_storage::st_must_exist::DataDirPin,
) -> Result<Option<Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>>, WeftonError> {
    use std::os::windows::fs::OpenOptionsExt;
    use wefton_state_ports::filesystem::{AcquisitionRequest, EntryKind, FilesystemPort};
    use windows::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    };
    let config = data_dir.join("config");
    match std::fs::symlink_metadata(&config) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(meaning_io(error)),
        Ok(_) => {}
    }
    let root = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(data_dir)
        .map_err(meaning_io)?;
    let (root_identity, _) = wefton_host_state::fs_identity::identity_of(&root)?;
    if !pin.matches_boundary(&root_identity) {
        return Err(meaning_io(std::io::Error::other(
            "data folder changed; retry",
        )));
    }
    let target = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
        .open(&config)
        .map_err(|error| {
            meaning_io(std::io::Error::other(format!(
                "cannot open config directory: {error} / 無法開啟設定資料夾：{error}"
            )))
        })?;
    let (identity, _) = wefton_host_state::fs_identity::identity_of(&target)?;
    if identity.kind != EntryKind::Directory
        || !wefton_host_state::folder_access::folder_owned_by_current_user(&target)
            .map_err(meaning_io)?
    {
        return Err(meaning_io(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "config directory belongs to another user / 設定資料夾屬於其他使用者",
        )));
    }
    let path = std::fs::canonicalize(&config).map_err(meaning_io)?;
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&path)?;
    let boundary = fs.acquire(&AcquisitionRequest {
        registered_source: path,
        authorized_identity: identity.clone(),
    })?;
    if boundary.identity() != identity {
        return Err(meaning_io(std::io::Error::other(
            "config directory changed; retry",
        )));
    }
    pin.check()?;
    Ok(Some(boundary))
}

/// Read the saved answer, reporting an unusable config folder or settings file.
pub fn meaning_checked(data_dir: &Path) -> Result<Option<bool>, WeftonError> {
    let answer = embed_settings(data_dir)?.and_then(|settings| settings.get("meaning")?.as_bool());
    if answer == Some(false) {
        // Another process may have changed the setting.
        crate::embed::store::evict_default_ort(data_dir);
    }
    Ok(answer)
}

pub(crate) fn embed_settings(
    data_dir: &Path,
) -> Result<Option<serde_json::Map<String, serde_json::Value>>, WeftonError> {
    #[cfg(not(windows))]
    use std::io::Read as _;
    const MAX_SETTINGS: u64 = 1024 * 1024;
    #[cfg(windows)]
    let bytes = {
        match std::fs::symlink_metadata(data_dir) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(meaning_io(error)),
            Ok(_) => {}
        }
        let pin = wefton_storage::st_must_exist::pin_data_dir(data_dir)?;
        let Some(config) = windows_config_boundary(data_dir, &pin)? else {
            return Ok(None);
        };
        let path = Path::new("embed.json");
        let Some(identity) = config.stat(path)? else {
            return Ok(None);
        };
        let file = config.acquire_owned(path, &identity, "search-settings")?;
        let bytes = file.read_bounded(MAX_SETTINGS as usize + 1)?;
        pin.check()?;
        bytes
    };
    #[cfg(target_os = "linux")]
    let file = {
        let root = match wefton_foundation::retention_dir::RetentionDir::open(data_dir) {
            Ok(root) => root,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(meaning_io(error)),
        };
        let Some(config) = config_dir(&root, false).map_err(meaning_io)? else {
            return Ok(None);
        };
        config.regular("embed.json")
    };
    #[cfg(not(any(target_os = "linux", windows)))]
    let file = std::fs::File::open(settings_path(data_dir));
    #[cfg(not(windows))]
    let file = match file {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(meaning_io(error)),
    };
    #[cfg(not(windows))]
    let mut bytes = Vec::new();
    #[cfg(not(windows))]
    file.take(MAX_SETTINGS + 1)
        .read_to_end(&mut bytes)
        .map_err(meaning_io)?;
    if bytes.len() as u64 > MAX_SETTINGS {
        return Err(meaning_io(std::io::Error::other(
            "search settings exceed 1 MiB",
        )));
    }
    let settings: serde_json::Map<String, serde_json::Value> = serde_json::from_slice(&bytes)
        .map_err(std::io::Error::other)
        .map_err(meaning_io)?;
    Ok(Some(settings))
}

/// Whether search by meaning is switched on; `None` when nobody has said.
pub fn meaning(data_dir: &Path) -> Option<bool> {
    match meaning_checked(data_dir) {
        Ok(answer) => answer,
        Err(error) => {
            wefton_foundation::eprintln_clean!(
                "Cannot read search settings: {} / 無法讀取搜尋設定",
                error.message
            );
            None
        }
    }
}

/// Store the answer, keeping the other keys of the file.
pub fn set_meaning(data_dir: &Path, on: bool) -> Result<(), WeftonError> {
    write_meaning(data_dir, on, None)?;
    if !on {
        crate::embed::store::evict_default_ort(data_dir);
    }
    Ok(())
}

pub(crate) fn save_slow_trial(data_dir: &Path, notice: &str) -> Result<(), WeftonError> {
    write_meaning(data_dir, false, Some(notice))?;
    crate::embed::store::evict_default_ort(data_dir);
    Ok(())
}

pub(crate) fn slow_trial_notice(data_dir: &Path) -> Option<String> {
    let map = embed_settings(data_dir).ok()??;
    if map.get("meaning")?.as_bool()? {
        return None;
    }
    Some(map.get("slowTrial")?.as_str()?.to_owned())
}

fn meaning_bytes(
    mut map: serde_json::Map<String, serde_json::Value>,
    on: bool,
    notice: Option<&str>,
) -> Result<Vec<u8>, WeftonError> {
    map.insert("meaning".into(), on.into());
    if let Some(line) = notice {
        map.insert("slowTrial".into(), line.into());
    } else {
        map.remove("slowTrial");
    }
    let bytes = serde_json::to_vec_pretty(&map)
        .map_err(std::io::Error::other)
        .map_err(meaning_io)?;
    if bytes.len() > 1024 * 1024 {
        return Err(meaning_io(std::io::Error::other(
            "search settings exceed 1 MiB",
        )));
    }
    Ok(bytes)
}

#[cfg(windows)]
fn write_meaning(data_dir: &Path, on: bool, notice: Option<&str>) -> Result<(), WeftonError> {
    set_meaning_portable_with_hook(data_dir, on, notice, || {})
}

#[cfg(all(test, any(windows, target_os = "linux")))]
fn set_meaning_portable(data_dir: &Path, on: bool) -> Result<(), WeftonError> {
    set_meaning_portable_with_hook(data_dir, on, None, || {})
}

#[cfg(any(windows, all(test, target_os = "linux")))]
fn set_meaning_portable_with_hook(
    data_dir: &Path,
    on: bool,
    notice: Option<&str>,
    after_pin: impl FnOnce(),
) -> Result<(), WeftonError> {
    use std::sync::atomic::{AtomicU64, Ordering};
    use wefton_state_ports::filesystem::{
        AcquisitionRequest, EntryKind, FilesystemPort, RenameDestination,
    };
    static STAGE: AtomicU64 = AtomicU64::new(0);
    const MAX_SETTINGS: usize = 1024 * 1024;

    std::fs::create_dir_all(data_dir).map_err(meaning_io)?;
    let pin = wefton_storage::st_must_exist::pin_data_dir(data_dir)?;
    after_pin();
    let root = std::fs::canonicalize(data_dir).map_err(meaning_io)?;
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&root)?;
    let checked = fs.checked_path(&root, false)?;
    let identity = checked
        .identity()
        .ok_or_else(|| meaning_io(std::io::Error::other("data folder identity unavailable")))?;
    let boundary = fs.acquire(&AcquisitionRequest {
        registered_source: root.clone(),
        authorized_identity: identity,
    })?;
    if !pin.matches_boundary(&boundary.identity()) {
        return Err(meaning_io(std::io::Error::other(
            "data folder changed; retry",
        )));
    }
    wefton_storage::st_store::with_pinned_format_write(&pin, || {
        pin.check()?;
        boundary.validate_for_launch()?;
        #[cfg(windows)]
        let linked = {
            use std::os::windows::fs::MetadataExt;
            use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
            std::fs::symlink_metadata(root.join("config"))
                .is_ok_and(|meta| meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0)
        };
        #[cfg(not(windows))]
        let linked = false;
        #[cfg(windows)]
        let linked_boundary = if linked {
            Some(windows_config_boundary(&root, &pin)?.ok_or_else(|| {
                meaning_io(std::io::Error::other(
                    "config link is unavailable / 設定資料夾連結無法使用",
                ))
            })?)
        } else {
            None
        };
        #[cfg(not(windows))]
        let linked_boundary: Option<
            Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>,
        > = None;
        let config = Path::new("config");
        if !linked {
            match boundary.stat(config)? {
                None => {
                    drop(boundary.create_private_directory(config)?);
                    boundary.sync_directory(Path::new(""))?;
                }
                Some(identity) if identity.kind == EntryKind::Directory => {}
                Some(_) => {
                    return Err(meaning_io(std::io::Error::other(
                        "config is not a directory",
                    )));
                }
            }
        }
        let config_boundary = linked_boundary.as_deref().unwrap_or(boundary.as_ref());
        let prefix = if linked { "" } else { "config/" };
        let file_name = format!("{prefix}embed.json");
        let file = Path::new(&file_name);
        let (mut destination, map): (
            Box<dyn RenameDestination>,
            serde_json::Map<String, serde_json::Value>,
        ) = match config_boundary.stat(file)? {
            Some(identity) => {
                let owned = config_boundary.acquire_owned(file, &identity, "search-settings")?;
                let bytes = owned.read_bounded(MAX_SETTINGS)?;
                let map = serde_json::from_slice(&bytes)
                    .map_err(std::io::Error::other)
                    .map_err(meaning_io)?;
                (owned, map)
            }
            None => (
                config_boundary.new_rename_destination(file)?,
                Default::default(),
            ),
        };
        let bytes = meaning_bytes(map, on, notice)?;
        let mut stage = None;
        for _ in 0..16 {
            let name = format!(
                "{prefix}.embed-{}-{}",
                std::process::id(),
                STAGE.fetch_add(1, Ordering::Relaxed)
            );
            match config_boundary.create_file(Path::new(&name), &bytes, 0o600) {
                Ok(file) => {
                    stage = Some(file);
                    break;
                }
                Err(error) if error.code == ErrorCode::Conflict => continue,
                Err(error) => return Err(error),
            }
        }
        let mut stage = stage
            .ok_or_else(|| meaning_io(std::io::Error::other("cannot stage search settings")))?;
        if let Err(error) = stage
            .sync()
            .and_then(|()| pin.check())
            .and_then(|()| stage.rename(destination.as_mut()))
        {
            let _ = stage.remove();
            return Err(error);
        }
        stage.sync()
    })
}

#[cfg(not(any(target_os = "linux", windows)))]
fn write_meaning(_data_dir: &Path, _on: bool, _notice: Option<&str>) -> Result<(), WeftonError> {
    Err(WeftonError {
        code: ErrorCode::Unsupported,
        message: "safe search settings writes are unavailable on this platform".into(),
        details: Default::default(),
    })
}

fn meaning_io(error: std::io::Error) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: error.to_string(),
        details: Default::default(),
    }
}

/// The root store lock and this settings write use the same pinned root.
#[cfg(target_os = "linux")]
fn write_meaning(data_dir: &Path, on: bool, notice: Option<&str>) -> Result<(), WeftonError> {
    use std::io::Read as _;
    let mut folder = std::fs::DirBuilder::new();
    std::os::unix::fs::DirBuilderExt::mode(&mut folder, 0o700);
    folder
        .recursive(true)
        .create(data_dir)
        .map_err(meaning_io)?;
    let (pin, root) = wefton_storage::st_must_exist::pin_retention_data_dir(data_dir)?;
    wefton_storage::st_store::with_pinned_format_write(&pin, || {
        const MAX_SETTINGS: u64 = 1024 * 1024;
        let config = config_dir(&root, true)
            .map_err(meaning_io)?
            .ok_or_else(|| meaning_io(std::io::Error::other("config directory missing")))?;
        root.sync().map_err(meaning_io)?;
        let mut bytes = Vec::new();
        let present = match config.regular("embed.json") {
            Ok(file) => {
                file.take(MAX_SETTINGS + 1)
                    .read_to_end(&mut bytes)
                    .map_err(meaning_io)?;
                true
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => return Err(meaning_io(error)),
        };
        if bytes.len() as u64 > MAX_SETTINGS {
            return Err(meaning_io(std::io::Error::other(
                "search settings exceed 1 MiB",
            )));
        }
        let map: serde_json::Map<String, serde_json::Value> = if !present {
            Default::default()
        } else {
            serde_json::from_slice(&bytes)
                .map_err(std::io::Error::other)
                .map_err(meaning_io)?
        };
        let bytes = meaning_bytes(map, on, notice)?;
        pin.check()?;
        config.replace("embed.json", &bytes).map_err(meaning_io)
    })
}

/// Whether the text meaning bundle (runtime plus text model) is
/// installed and pinned. No download, no waiting; damaged files are
/// set aside as usual, with their sentence kept for the command.
pub fn text_bundle_present(data_dir: &Path) -> bool {
    [ONNXRUNTIME, TEXT_MODEL]
        .iter()
        .filter_map(|key| catalog::find(key))
        .all(|part| missing_files(data_dir, &part).0.is_empty())
}

/// Total size of the parts search by meaning needs, in MB.
pub fn text_parts_megabytes() -> u64 {
    megabytes(
        [ONNXRUNTIME, TEXT_MODEL]
            .iter()
            .filter_map(|key| catalog::find(key))
            .map(|p| p.bytes())
            .sum(),
    )
}

pub fn megabytes(bytes: u64) -> u64 {
    bytes.div_ceil(1_000_000)
}

/// The sentence for a file that was set aside, with the command that fetches
/// it again. It is also kept for the command's own answer.
fn damaged(path: &Path) -> String {
    let path = path.to_string_lossy();
    let path = crate::embed::integrity_name(&path);
    let line = format!(
        "{path} is not what was downloaded and was set aside as {path}.damaged; run `wefton library index <id>` to fetch it again. / {path} 與下載的內容不同，已移到 {path}.damaged；請執行 `wefton library index <id>` 重新下載。"
    );
    if let Ok(mut notes) = NOTES.lock() {
        notes.push(line.clone());
    }
    line
}

/// The files of a part that are not installed: not there, or not the pinned
/// bytes (those are set aside, and each has its sentence in the second list).
pub fn missing_files(data_dir: &Path, part: &Part) -> (Vec<PartFile>, Vec<String>) {
    let mut said = Vec::new();
    let mut good =
        |path: PathBuf, bytes: u64, sha256: &str| match receipt::check(&path, bytes, sha256) {
            Ok(Checked::Good(_)) => true,
            Ok(Checked::Damaged) => {
                said.push(damaged(&path));
                false
            }
            Ok(Checked::Missing) | Err(_) => false,
        };
    let missing = part
        .files
        .iter()
        .filter(|file| {
            let dest = data_dir.join(&file.dest);
            if file.members.is_empty() {
                !good(dest, file.bytes, &file.sha256)
            } else {
                // Every member is looked at, so each damaged one is said.
                let absent = file
                    .members
                    .iter()
                    .filter(|m| {
                        if m.sha256.is_empty() {
                            !dest.join(&m.to).is_file()
                        } else {
                            !good(dest.join(&m.to), m.bytes, &m.sha256)
                        }
                    })
                    .count();
                absent > 0
            }
        })
        .cloned()
        .collect();
    (missing, said)
}

/// One installed, pinned file of a part, checked and held open for loading.
pub fn installed(
    data_dir: &Path,
    key: &str,
    name: &str,
) -> Result<(PathBuf, std::fs::File), WeftonError> {
    let pin = catalog::find(key).and_then(|part| {
        part.files.iter().find_map(|file| {
            let dest = data_dir.join(&file.dest);
            if file.members.is_empty() {
                (dest.file_name()? == name).then(|| (dest.clone(), file.bytes, file.sha256.clone()))
            } else {
                file.members
                    .iter()
                    .find(|m| m.to == name && !m.sha256.is_empty())
                    .map(|m| (dest.join(&m.to), m.bytes, m.sha256.clone()))
            }
        })
    });
    let Some((path, bytes, sha256)) = pin else {
        return Err(crate::embed::model_unavailable_error(format!(
            "there is no {name} for this kind of machine"
        )));
    };
    match receipt::check(&path, bytes, &sha256) {
        Ok(Checked::Good(file)) => Ok((path, file)),
        Ok(Checked::Damaged) => Err(crate::embed::model_integrity_error(damaged(&path))),
        Ok(Checked::Missing) => Err(crate::embed::model_unavailable_error(format!(
            "{name} is not installed at {}",
            path.display()
        ))),
        Err(error) => Err(crate::embed::model_unavailable_error(format!(
            "cannot check {}: {error}",
            path.display()
        ))),
    }
}

pub(crate) use receipt::{identity as file_identity, still_same};

/// The files of a part that are loaded, each with its pin.
fn pins(data_dir: &Path, part: &Part) -> Vec<(PathBuf, String)> {
    let mut out = Vec::new();
    for file in &part.files {
        let dest = data_dir.join(&file.dest);
        if file.members.is_empty() {
            out.push((dest, file.sha256.clone()));
        }
    }
    out
}

/// Loads a model part: text, pictures and sound alike. Its files are checked,
/// then given to `load` by name, then looked at once more. When one of them is
/// no longer the checked file, what was loaded is thrown away and the whole is
/// done once more; after that it is said.
pub fn load_unchanged<T>(
    data_dir: &Path,
    key: &str,
    mut load: impl FnMut() -> Result<T, WeftonError>,
) -> Result<T, WeftonError> {
    let part = catalog::find(key).ok_or_else(|| {
        crate::embed::model_unavailable_error("there is no model for this kind of machine")
    })?;
    let pins = pins(data_dir, &part);
    for _ in 0..2 {
        let mut checked = Vec::with_capacity(pins.len());
        for (path, _) in &pins {
            let name = path.file_name().and_then(|name| name.to_str());
            let (_, file) = installed(data_dir, key, name.unwrap_or_default())?;
            let seen = receipt::identity(&file).map_err(|e| {
                crate::embed::model_unavailable_error(format!(
                    "cannot check {}: {e}",
                    path.display()
                ))
            })?;
            checked.push((path, seen));
        }
        replace_for_test(data_dir, &pins);
        let loaded = load();
        if checked
            .iter()
            .all(|(path, seen)| receipt::still_same(path, seen))
        {
            return loaded;
        }
        drop(loaded);
    }
    let name = crate::embed::integrity_name(&part.name);
    Err(crate::embed::model_integrity_error(format!(
        "the files of {name} changed while they were loaded; run `wefton library index <id>` / {name} 的檔案在載入時被改動；請執行 `wefton library index <id>`"
    )))
}

/// Debug builds with a stand-in list only: what an update that runs beside us
/// does, between the check and the loading.
fn replace_for_test(data_dir: &Path, pins: &[(PathBuf, String)]) {
    if !cfg!(debug_assertions) || std::env::var_os(catalog::ENV_CATALOG).is_none() {
        return;
    }
    let Some(named) = std::env::var_os("WEFTON_PARTS_REPLACED_ON_LOAD") else {
        return;
    };
    let path = data_dir.join(named);
    if pins.iter().any(|(pinned, _)| *pinned == path) {
        let other = path.with_extension("other");
        if wefton_foundation::durable::replace(&other, b"another file").is_ok() {
            let _ = std::fs::rename(other, path);
        }
    }
}

fn unavailable(en: String, zh: String) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: format!("{en} / {zh}"),
        details: [(
            "reason".to_owned(),
            JsonValue::String("part_unavailable".to_owned()),
        )]
        .into(),
    }
}

fn host_of(url: &str) -> &str {
    url.split('/').nth(2).unwrap_or(url)
}

/// A debug build (every test run) never fetches from the publishers by
/// accident: it needs a stand-in list, or this said out loud.
fn may_reach_publishers() -> bool {
    !cfg!(debug_assertions)
        || std::env::var_os(catalog::ENV_CATALOG).is_some()
        || std::env::var_os(ENV_REAL).is_some()
}

/// Lets a debug build download the real parts.
pub const ENV_REAL: &str = "WEFTON_PARTS_REAL";

/// Fetch what the named parts still lack. Does nothing without a
/// downloader. The person is told before it starts and when it ends; a
/// failure is told too and returned, and what arrived is kept for the next
/// try.
pub fn ensure(data_dir: &Path, keys: &[&str]) -> Result<(), WeftonError> {
    if !may_reach_publishers() {
        return Ok(());
    }
    let guard = DOWNLOADER.read().ok();
    let Some(downloader) = guard.as_ref().and_then(|g| g.as_ref()) else {
        return Ok(());
    };
    let wanted: Vec<(Part, Vec<PartFile>)> = keys
        .iter()
        .filter_map(|key| catalog::find(key))
        .map(|part| {
            let (files, damaged) = missing_files(data_dir, &part);
            for line in damaged {
                (downloader.say)(&line);
            }
            (part, files)
        })
        .filter(|(_, files)| !files.is_empty())
        .collect();
    if wanted.is_empty() {
        return Ok(());
    }
    download(data_dir, downloader, &wanted).inspect_err(|error| {
        tell(
            &downloader.say,
            format!(
                "Download did not finish: {} It continues the next time. / 下載未完成，下次會接著下載。",
                error.message
            ),
        );
    })
}

fn download(
    data_dir: &Path,
    downloader: &Downloader,
    wanted: &[(Part, Vec<PartFile>)],
) -> Result<(), WeftonError> {
    let io = |error: std::io::Error| {
        unavailable(
            format!("could not write the part: {error}."),
            format!("無法寫入元件：{error}。"),
        )
    };
    let runtimes = data_dir.join("runtimes");
    let stage = runtimes.join(".parts-stage");
    std::fs::create_dir_all(&stage).map_err(io)?;
    // One download at a time over all processes; the lock goes with the process.
    let lock = std::fs::File::options()
        .create(true)
        .append(true)
        .open(runtimes.join(".parts.lock"))
        .map_err(io)?;
    if lock.try_lock().is_err() {
        return Err(unavailable(
            "another wefton process is downloading parts now.".to_owned(),
            "另一個 wefton 程序正在下載元件。".to_owned(),
        ));
    }
    clear_leftovers(&stage);
    for (part, _) in wanted {
        // Asked again under the lock: another process may just have done it.
        let (files, _) = missing_files(data_dir, part);
        if files.is_empty() {
            continue;
        }
        let size = megabytes(files.iter().map(|f| f.bytes).sum());
        let mut hosts: Vec<&str> = files.iter().map(|f| host_of(&f.url)).collect();
        hosts.dedup();
        let from = hosts.join(", ");
        tell(
            &downloader.say,
            format!(
                "Downloading {}: {size} MB from {from}. / 正在下載 {}：{size} MB，來源 {from}。",
                part.name, part.name
            ),
        );
        for file in &files {
            let staged = downloader.fetch.fetch(&PartRequest {
                url: &file.url,
                sha256: &file.sha256,
                max_bytes: file.bytes,
                redirect: file.redirect.as_deref(),
                stage: &stage,
            })?;
            let dest = data_dir.join(&file.dest);
            let placed = if file.members.is_empty() {
                std::fs::create_dir_all(dest.parent().unwrap_or(data_dir))
                    .and_then(|()| receipt::place(&staged, &dest, file.bytes, &file.sha256))
            } else {
                unpack::unpack(&staged, &dest, &file.members)
            };
            let _ = std::fs::remove_file(&staged);
            placed.map_err(io)?;
        }
        tell(
            &downloader.say,
            format!(
                "Downloaded and checked {}. / 已下載並驗證 {}。",
                part.name, part.name
            ),
        );
    }
    Ok(())
}

/// Finished downloads a stopped process did not move away. Partial ones stay
/// so that the next try continues them.
fn clear_leftovers(stage: &Path) {
    let Ok(entries) = std::fs::read_dir(stage) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let kept = [".part", ".guard", ".lockdir"]
            .iter()
            .any(|end| name.ends_with(end));
        if !kept {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[cfg(all(test, any(target_os = "linux", windows)))]
mod updatewalk_portable_tests {
    use super::*;
    use wefton_state_ports::store::{InsertRecord, StorePort};

    #[cfg(unix)]
    #[test]
    fn portable_settings_refuses_a_swapped_root() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let moved = root.path().join("old-data");
        std::fs::create_dir(&data).unwrap();
        let result = set_meaning_portable_with_hook(&data, true, None, || {
            std::fs::rename(&data, &moved).unwrap();
            std::fs::create_dir(&data).unwrap();
            std::fs::write(data.join("keep"), b"unchanged").unwrap();
        });
        assert!(result.is_err(), "a replaced data root must be refused");
        assert_eq!(std::fs::read(data.join("keep")).unwrap(), b"unchanged");
        assert!(!data.join("config").exists());
        assert!(!moved.join("config").exists());
    }

    #[cfg(unix)]
    #[test]
    fn portable_settings_refuses_linked_config_directory() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let outside = root.path().join("outside");
        std::fs::create_dir(&data).unwrap();
        std::fs::create_dir(&outside).unwrap();
        let file = outside.join("embed.json");
        std::fs::write(&file, br#"{"meaning":false,"other":"keep"}"#).unwrap();
        std::os::unix::fs::symlink(&outside, data.join("config")).unwrap();
        let result = set_meaning_portable(&data, true);
        assert!(result.is_err(), "a linked config directory must be refused");
        assert_eq!(
            std::fs::read(&file).unwrap(),
            br#"{"meaning":false,"other":"keep"}"#
        );
    }

    #[cfg(unix)]
    #[test]
    fn portable_settings_refuses_linked_settings_file() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let outside = root.path().join("outside");
        std::fs::create_dir_all(data.join("config")).unwrap();
        std::fs::write(&outside, br#"{"meaning":false}"#).unwrap();
        let config = data.join("config/embed.json");
        std::os::unix::fs::symlink(&outside, &config).unwrap();
        assert!(set_meaning_portable(&data, true).is_err());
        assert_eq!(std::fs::read(&outside).unwrap(), br#"{"meaning":false}"#);
    }

    #[test]
    fn portable_settings_refuses_newer_store() {
        let root = tempfile::tempdir().unwrap();
        let store =
            wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
                dir: root.path().to_path_buf(),
                lock_timeout: std::time::Duration::from_secs(10),
                max_cache_bytes: 0,
            });
        store
            .insert(
                "usage-blocked",
                &InsertRecord {
                    id: "keep".into(),
                    fields: Default::default(),
                },
            )
            .unwrap();
        drop(store);
        set_meaning_portable(root.path(), false).unwrap();
        assert_eq!(meaning(root.path()), Some(false));
        let original = std::fs::read(settings_path(root.path())).unwrap();
        let db = rusqlite::Connection::open(root.path().join("wefton.db")).unwrap();
        db.execute(
            "UPDATE store_meta SET value='2' WHERE key='format_write_min'",
            [],
        )
        .unwrap();
        drop(db);
        let error = set_meaning_portable(root.path(), true).unwrap_err();
        assert!(error.message.contains("update wefton"), "{error:?}");
        assert_eq!(std::fs::read(settings_path(root.path())).unwrap(), original);
        let db = rusqlite::Connection::open(root.path().join("wefton.db")).unwrap();
        db.execute(
            "UPDATE store_meta SET value='1' WHERE key='format_write_min'",
            [],
        )
        .unwrap();
        drop(db);
        set_meaning_portable(root.path(), true).unwrap();
        assert_eq!(meaning(root.path()), Some(true));
        std::fs::write(settings_path(root.path()), b"{").unwrap();
        assert!(set_meaning_portable(root.path(), false).is_err());
        assert_eq!(std::fs::read(settings_path(root.path())).unwrap(), b"{");
        std::fs::write(settings_path(root.path()), vec![b'x'; 1024 * 1024 + 1]).unwrap();
        assert!(set_meaning_portable(root.path(), false).is_err());
        assert_eq!(
            std::fs::metadata(settings_path(root.path())).unwrap().len(),
            1024 * 1024 + 1
        );
    }
}

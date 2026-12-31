use std::path::{Path, PathBuf};
use wefton_foundation::core_error::{ErrorCode, WeftonError};

fn file_error(path: &Path, code: ErrorCode) -> WeftonError {
    WeftonError {
        code,
        message: format!("backup key file unavailable: {}", path.display()),
        details: Default::default(),
    }
}

const TEMP_REMOVE_ATTEMPTS: u32 = 3;

fn remove_temporary_with(
    temporary: &Path,
    remove: &mut dyn FnMut(&Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let mut last_error = None;
    for attempt in 0..TEMP_REMOVE_ATTEMPTS {
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_millis(10 * u64::from(attempt)));
        }
        match remove(temporary) {
            Ok(()) => return Ok(()),
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error.expect("at least one removal attempt"))
}

fn remove_temporary_file(temporary: &Path) -> std::io::Result<()> {
    #[cfg(all(test, windows))]
    win::before_temp_remove_attempt_for_test();
    #[cfg(all(test, unix))]
    before_temp_remove_attempt_for_test();
    std::fs::remove_file(temporary)
}

#[cfg(all(test, unix))]
thread_local! {
    static TEMP_HOLD_MODE: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
    static TEMP_REMOVE_CALLS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    static TEMP_HOLD_PARENT: std::cell::RefCell<Option<(PathBuf, std::fs::Permissions)>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(all(test, unix))]
fn set_temp_hold_for_test(mode: u8) {
    TEMP_HOLD_MODE.with(|cell| cell.set(mode));
    TEMP_REMOVE_CALLS.with(|cell| cell.set(0));
    TEMP_HOLD_PARENT.with(|cell| *cell.borrow_mut() = None);
}

#[cfg(all(test, unix))]
fn arm_temp_hold_for_test(parent: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if TEMP_HOLD_MODE.with(|cell| cell.get()) == 0 {
        return;
    }
    let original = std::fs::metadata(parent)
        .expect("hold key directory")
        .permissions();
    let revoked = std::fs::Permissions::from_mode(original.mode() & !0o222);
    std::fs::set_permissions(parent, revoked).expect("revoke key directory write");
    TEMP_HOLD_PARENT.with(|cell| *cell.borrow_mut() = Some((parent.to_path_buf(), original)));
}

#[cfg(all(test, unix))]
fn restore_temp_hold_parent() {
    TEMP_HOLD_PARENT.with(|cell| {
        if let Some((parent, original)) = cell.borrow_mut().take() {
            std::fs::set_permissions(&parent, original).expect("restore key directory write");
        }
    });
}

#[cfg(all(test, unix))]
fn before_temp_remove_attempt_for_test() {
    let calls = TEMP_REMOVE_CALLS.with(|cell| {
        let next = cell.get() + 1;
        cell.set(next);
        next
    });
    if TEMP_HOLD_MODE.with(|cell| cell.get()) == 2 && calls == 2 {
        restore_temp_hold_parent();
    }
}

#[cfg(all(test, unix))]
fn clear_temp_hold_for_test() {
    restore_temp_hold_parent();
    TEMP_HOLD_MODE.with(|cell| cell.set(0));
}

#[cfg(all(test, unix))]
fn temp_remove_calls_for_test() -> u32 {
    TEMP_REMOVE_CALLS.with(|cell| cell.get())
}

fn settle_with(
    result: Result<PathBuf, WeftonError>,
    requested: &Path,
    temporary: &Path,
    remove: &mut dyn FnMut(&Path) -> std::io::Result<()>,
) -> Result<PathBuf, WeftonError> {
    match remove_temporary_with(temporary, remove) {
        Ok(()) => result,
        Err(_) => match result {
            Err(mut error) => {
                let left = temporary.display();
                error.message.push_str(&format!(
                    "; temporary key file left behind: {left} / 暫存金鑰檔案殘留：{left}"
                ));
                Err(error)
            }
            Ok(_) => Err(WeftonError {
                code: ErrorCode::IoError,
                message: format!(
                    "backup key file unavailable: {requested}; temporary key file left behind: {left} / 備份金鑰檔案無法使用：{requested}；暫存金鑰檔案殘留：{left}",
                    requested = requested.display(),
                    left = temporary.display()
                ),
                details: Default::default(),
            }),
        },
    }
}

fn settle_keygen(
    result: Result<PathBuf, WeftonError>,
    requested: &Path,
    temporary: &Path,
) -> Result<PathBuf, WeftonError> {
    settle_with(result, requested, temporary, &mut remove_temporary_file)
}

#[cfg(unix)]
pub(super) fn read(path: &Path) -> Result<Vec<u8>, WeftonError> {
    use std::io::Read;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
        .map_err(|_| file_error(path, ErrorCode::IoError))?;
    let metadata = file
        .metadata()
        .map_err(|_| file_error(path, ErrorCode::IoError))?;
    if !metadata.is_file() || metadata.nlink() != 1 {
        return Err(file_error(path, ErrorCode::Forbidden));
    }
    // A key file is tiny; never load an unbounded file into memory.
    const MAX_KEY_FILE_BYTES: u64 = 1_048_576;
    if metadata.len() > MAX_KEY_FILE_BYTES {
        return Err(file_error(path, ErrorCode::Forbidden));
    }
    let mut bytes = Vec::new();
    file.take(MAX_KEY_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| file_error(path, ErrorCode::IoError))?;
    if bytes.len() as u64 > MAX_KEY_FILE_BYTES {
        return Err(file_error(path, ErrorCode::Forbidden));
    }
    Ok(bytes)
}

#[cfg(windows)]
#[path = "key_files_win.rs"]
mod win;

#[cfg(windows)]
pub(super) fn generate(path: &Path) -> Result<PathBuf, WeftonError> {
    win::generate(path)
}

#[cfg(windows)]
pub(super) fn read(path: &Path) -> Result<Vec<u8>, WeftonError> {
    win::read(path)
}

#[cfg(not(any(unix, windows)))]
pub(super) fn read(path: &Path) -> Result<Vec<u8>, WeftonError> {
    Err(file_error(path, ErrorCode::Unsupported))
}

#[cfg(unix)]
pub(super) fn generate(path: &Path) -> Result<PathBuf, WeftonError> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;

    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let parent = std::fs::canonicalize(parent).map_err(|_| file_error(path, ErrorCode::IoError))?;
    let name = path
        .file_name()
        .ok_or_else(|| file_error(path, ErrorCode::InvalidInput))?;
    let destination = parent.join(name);
    let mut key = [0u8; 32];
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut key).map_err(|_| file_error(path, ErrorCode::IoError))?;
    getrandom::fill(&mut nonce).map_err(|_| file_error(path, ErrorCode::IoError))?;
    let suffix = nonce
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let temporary = parent.join(format!(".wefton-backup-key-{suffix}"));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&temporary)
        .map_err(|_| file_error(path, ErrorCode::IoError))?;
    let result = (|| {
        file.write_all(&key)
            .and_then(|()| file.sync_all())
            .map_err(|_| file_error(path, ErrorCode::IoError))?;
        std::fs::hard_link(&temporary, &destination)
            .map_err(|_| file_error(path, ErrorCode::IoError))?;
        std::fs::File::open(&parent)
            .and_then(|directory| directory.sync_all())
            .map_err(|_| file_error(path, ErrorCode::IoError))?;
        Ok(destination)
    })();
    drop(file);
    #[cfg(test)]
    arm_temp_hold_for_test(&parent);
    let settled = settle_keygen(result, path, &temporary);
    #[cfg(test)]
    clear_temp_hold_for_test();
    settled
}

#[cfg(not(any(unix, windows)))]
pub(super) fn generate(path: &Path) -> Result<PathBuf, WeftonError> {
    Err(file_error(path, ErrorCode::Unsupported))
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use super::*;

    #[cfg(unix)]
    fn leftovers(directory: &Path) -> Vec<PathBuf> {
        let mut found: Vec<PathBuf> = std::fs::read_dir(directory)
            .unwrap()
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| {
                path.file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with(".wefton-backup-key-"))
            })
            .collect();
        found.sort();
        found
    }

    #[cfg(unix)]
    #[test]
    fn unix_keygen_blocked_temp_removal_names_leftover() {
        let directory = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(directory.path()).unwrap();
        let path = root.join("backup.key");
        set_temp_hold_for_test(1);
        let error = crate::st_backup::backup_keygen(&path).unwrap_err();
        assert_eq!(temp_remove_calls_for_test(), 3);
        assert_eq!(error.code, ErrorCode::IoError);
        let left = leftovers(&root);
        assert_eq!(left.len(), 1, "leftover temp key file missing");
        assert!(
            error.message.contains(&left[0].display().to_string()),
            "{}",
            error.message
        );
        assert_leftover_warning(&error.message, &left[0]);
        std::fs::remove_file(&left[0]).unwrap();
    }

    /// The leftover note is one "English / 繁體中文" clause naming the file in
    /// both halves, with no Chinese in parentheses.
    #[cfg(unix)]
    fn assert_leftover_warning(message: &str, left: &Path) {
        let left = left.display();
        let english = format!("temporary key file left behind: {left} / ");
        assert!(message.contains(&english), "{message}");
        assert!(
            message.ends_with(&format!("暫存金鑰檔案殘留：{left}")),
            "{message}"
        );
        assert!(
            !message.contains('(') && !message.contains('（'),
            "{message}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn unix_keygen_link_failure_keeps_cause_and_names_leftover() {
        let directory = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(directory.path()).unwrap();
        let path = root.join("backup.key");
        std::fs::write(&path, [0u8; 32]).unwrap();
        set_temp_hold_for_test(1);
        let error = crate::st_backup::backup_keygen(&path).unwrap_err();
        assert_eq!(temp_remove_calls_for_test(), 3);
        let primary = file_error(&path, ErrorCode::IoError);
        assert_eq!(error.code, primary.code);
        assert!(
            error.message.starts_with(&primary.message),
            "{}",
            error.message
        );
        let left = leftovers(&root);
        assert_eq!(left.len(), 1, "leftover temp key file missing");
        assert!(
            error.message.contains(&left[0].display().to_string()),
            "{}",
            error.message
        );
        assert_leftover_warning(&error.message, &left[0]);
        std::fs::remove_file(&left[0]).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn unix_keygen_temp_removal_retry_succeeds() {
        let directory = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(directory.path()).unwrap();
        let path = root.join("backup.key");
        set_temp_hold_for_test(2);
        let created = crate::st_backup::backup_keygen(&path).unwrap();
        assert_eq!(temp_remove_calls_for_test(), 2);
        assert!(created.exists());
        assert!(
            leftovers(&root).is_empty(),
            "leftover temp key file remains"
        );
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
    }
}

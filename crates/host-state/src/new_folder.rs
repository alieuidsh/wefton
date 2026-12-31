//! A command's own output folder: created only when it does not exist yet, never through a
//! link, and private to the current user.
//!
//! Rules:
//! - an existing real folder is used as it is;
//! - a link, junction or other reparse point at the path is refused;
//! - only the final folder is created; its parent must already exist;
//! - the new folder is created without following links and private (mode 0700 on Unix; on
//!   Windows a protected ACL for the current user, SYSTEM and Administrators).
//!
//! Nothing here ever deletes: a command that fails after creating its folder leaves it and
//! names it, so no deletion can hit a folder that was swapped in meanwhile.

use std::path::{Path, PathBuf};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

/// What [`prepare`] found or made at the target path.
#[derive(Debug, PartialEq, Eq)]
pub enum Target {
    /// A real folder was already there and is used as it is.
    Existing,
    /// This call created the folder at this path.
    Created(PathBuf),
}

fn refusal(code: ErrorCode, reason: &str, message: String) -> WeftonError {
    WeftonError {
        code,
        message,
        details: [("reason".to_string(), JsonValue::String(reason.into()))].into(),
    }
}

fn link_refusal(path: &Path) -> WeftonError {
    let path = path.display();
    refusal(
        ErrorCode::Forbidden,
        "target_is_link",
        format!(
            "{path} is a link or junction; give a real folder or a path that does not exist yet / {path} 是連結或連接點；請改用實際資料夾或尚不存在的路徑"
        ),
    )
}

fn changed(path: &Path) -> WeftonError {
    let path = path.display();
    refusal(
        ErrorCode::Forbidden,
        "target_changed",
        format!("{path} changed while it was being created / {path} 在建立時被變更"),
    )
}

fn create_failed(path: &Path, error: &std::io::Error) -> WeftonError {
    let path = path.display();
    refusal(
        ErrorCode::IoError,
        "target_create_failed",
        format!("cannot create folder {path}: {error} / 無法建立資料夾 {path}：{error}"),
    )
}

fn is_link(metadata: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Any reparse point: symbolic links, junctions and mount points alike.
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

/// Uses `path` as a command's output folder: an existing real folder as it is, or a new
/// private folder created at a path that does not exist yet.
pub fn prepare(path: &Path) -> Result<Target, WeftonError> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if is_link(&metadata) => return Err(link_refusal(path)),
        Ok(metadata) if metadata.is_dir() => return Ok(Target::Existing),
        Ok(_) => {
            let shown = path.display();
            return Err(refusal(
                ErrorCode::InvalidInput,
                "target_not_folder",
                format!("{shown} exists and is not a folder / {shown} 已存在且不是資料夾"),
            ));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(create_failed(path, &error)),
    }
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    if path.file_name().is_none() || !std::fs::metadata(parent).is_ok_and(|m| m.is_dir()) {
        let shown = parent.display();
        return Err(refusal(
            ErrorCode::NotFound,
            "target_parent_missing",
            format!(
                "the folder {shown} does not exist; create it first / 資料夾 {shown} 不存在；請先建立"
            ),
        ));
    }
    create(parent, path)?;
    Ok(Target::Created(path.to_path_buf()))
}

#[cfg(unix)]
fn create(parent: &Path, path: &Path) -> Result<(), WeftonError> {
    use rustix::fs::{FileType, Mode, OFlags};
    let name = path.file_name().expect("checked above");
    let dir = rustix::fs::open(
        parent,
        OFlags::DIRECTORY | OFlags::RDONLY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|error| create_failed(path, &error.into()))?;
    // mkdirat never follows a link at the final name: an existing entry is EEXIST.
    match rustix::fs::mkdirat(&dir, name, Mode::from_raw_mode(0o700)) {
        Ok(()) => {}
        Err(rustix::io::Errno::EXIST) => return Err(changed(path)),
        Err(error) => return Err(create_failed(path, &error.into())),
    }
    let folder = rustix::fs::openat(
        &dir,
        name,
        OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::RDONLY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|_| changed(path))?;
    let stat = rustix::fs::fstat(&folder).map_err(|_| changed(path))?;
    // A folder someone else put there in between is not ours: other owner or other mode.
    if FileType::from_raw_mode(stat.st_mode) != FileType::Directory
        || stat.st_uid != rustix::process::geteuid().as_raw()
        || stat.st_mode & 0o077 != 0
    {
        return Err(changed(path));
    }
    Ok(())
}

#[cfg(windows)]
fn create(_parent: &Path, path: &Path) -> Result<(), WeftonError> {
    // CreateDirectoryW fails on any existing entry, links included, and applies the
    // protected private ACL at creation.
    crate::data_root::create_private_dir(path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::AlreadyExists {
            changed(path)
        } else {
            create_failed(path, &error)
        }
    })?;
    let file = crate::fs_identity::open_no_follow(path).map_err(|_| changed(path))?;
    let (identity, _) = crate::fs_identity::identity_of(&file).map_err(|_| changed(path))?;
    if identity.kind != wefton_state_ports::filesystem::EntryKind::Directory
        || crate::file_credential_store::verify_ancestor_access(&file, path, true).is_err()
    {
        return Err(changed(path));
    }
    Ok(())
}

#[cfg(not(any(unix, windows)))]
fn create(_parent: &Path, path: &Path) -> Result<(), WeftonError> {
    Err(create_failed(
        path,
        &std::io::Error::from(std::io::ErrorKind::Unsupported),
    ))
}

#[cfg(test)]
#[path = "new_folder_tests.rs"]
mod tests;

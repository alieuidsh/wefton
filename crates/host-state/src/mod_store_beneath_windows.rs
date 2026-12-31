//! Windows half of the mod store's folder walk: each name is opened relative
//! to its parent's handle, a reparse point is opened itself and refused, and
//! a folder handle is held without delete sharing, so the folder cannot be
//! swapped while it is in use.

use std::fs::File;
use std::io;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

use crate::file_credential_store::{nt_open_relative, with_owner_only_attributes};

use super::Fault;

const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const SHARE_READ_WRITE: u32 = 0x0000_0001 | 0x0000_0002;
const SHARE_ALL: u32 = SHARE_READ_WRITE | 0x0000_0004;
const OPEN_EXISTING_ENTRY: u32 = 1;
const CREATE_NEW_ENTRY: u32 = 2;
const BACKUP_SEMANTICS: u32 = 0x0200_0000;
const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const REPARSE_POINT: u32 = 0x0000_0400;

fn is_link(file: &File) -> io::Result<bool> {
    Ok(file.metadata()?.file_attributes() & REPARSE_POINT != 0)
}

pub(super) fn open_root(path: &Path, follow: bool) -> Result<File, Fault> {
    let flags = if follow {
        BACKUP_SEMANTICS
    } else {
        BACKUP_SEMANTICS | OPEN_REPARSE_POINT
    };
    let file = File::options()
        .read(true)
        .share_mode(SHARE_READ_WRITE)
        .custom_flags(flags)
        .open(path)?;
    if !follow && is_link(&file)? {
        return Err(Fault::Link);
    }
    if !file.metadata()?.is_dir() {
        return Err(Fault::Other);
    }
    Ok(file)
}

fn open_entry(parent: &File, name: &str, share: u32, folder: bool) -> io::Result<File> {
    nt_open_relative(
        parent,
        name,
        GENERIC_READ,
        share,
        OPEN_EXISTING_ENTRY,
        folder,
        None,
    )
}

pub(super) fn open_folder(parent: &File, name: &str) -> Result<File, Fault> {
    match open_entry(parent, name, SHARE_READ_WRITE, true) {
        Ok(file) if is_link(&file)? => Err(Fault::Link),
        Ok(file) => Ok(file),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Err(Fault::Missing),
        // Not a folder: a link to a file is refused as a link.
        Err(_) => match open_entry(parent, name, SHARE_ALL, false) {
            Ok(file) if is_link(&file)? => Err(Fault::Link),
            Ok(_) => Err(Fault::Missing),
            Err(error) => Err(error.into()),
        },
    }
}

pub(super) fn open_file(parent: &File, name: &str) -> Result<File, Fault> {
    match open_entry(parent, name, SHARE_ALL, false) {
        Ok(file) if is_link(&file)? => Err(Fault::Link),
        Ok(file) if file.metadata()?.is_file() => Ok(file),
        Ok(_) => Err(Fault::Other),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Err(Fault::Missing),
        // A folder or folder link where a file was expected.
        Err(error) => match open_entry(parent, name, SHARE_ALL, true) {
            Ok(folder) if is_link(&folder)? => Err(Fault::Link),
            Ok(_) => Err(Fault::Other),
            Err(_) => Err(error.into()),
        },
    }
}

/// Creates one entry that only the current user can reach.
fn create_private(parent: &File, name: &str, folder: bool) -> io::Result<File> {
    with_owner_only_attributes(0, |attributes| {
        Ok(nt_open_relative(
            parent,
            name,
            GENERIC_READ | GENERIC_WRITE,
            SHARE_ALL,
            CREATE_NEW_ENTRY,
            folder,
            Some(attributes.lpSecurityDescriptor),
        ))
    })
    .map_err(|error| io::Error::other(error.message))?
}

pub(super) fn create_folder(parent: &File, name: &str) -> io::Result<()> {
    create_private(parent, name, true).map(drop)
}

pub(super) fn create_file(parent: &File, name: &str) -> io::Result<File> {
    create_private(parent, name, false)
}

pub(super) fn names(_folder: &File, path: &Path) -> io::Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in std::fs::read_dir(path)? {
        if let Ok(name) = entry?.file_name().into_string() {
            names.push(name);
        }
    }
    Ok(names)
}

pub(super) fn rename(_folder: &File, path: &Path, from: &str, to: &str) -> io::Result<()> {
    std::fs::rename(path.join(from), path.join(to))
}

pub(super) fn remove(_folder: &File, path: &Path, name: &str) -> io::Result<()> {
    let target = path.join(name);
    let meta = std::fs::symlink_metadata(&target)?;
    if meta.file_attributes() & REPARSE_POINT != 0 {
        // A link is removed itself, as a folder link or a file link.
        std::fs::remove_dir(&target).or_else(|_| std::fs::remove_file(&target))
    } else if meta.is_dir() {
        std::fs::remove_dir_all(&target)
    } else {
        std::fs::remove_file(&target)
    }
}

//! Handle-relative Windows login files under the same ACL boundary as the credential store.

use super::{
    FILE_SHARE_ALL, delete_by_handle, error, io, nt_open_relative, open_root_by_handle,
    rename_by_handle, verify_ancestor_access, verify_owner_only_for, with_owner_only_attributes,
};
use crate::fs_identity::identity_of;
use std::fs::File;
use std::io::{ErrorKind, Write};
use std::path::Path;
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_state_ports::filesystem::{EntryIdentity, EntryKind};
use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
use windows::Win32::Security::{CONTAINER_INHERIT_ACE, OBJECT_INHERIT_ACE};

const SHARE_READ_WRITE: u32 = 3;
const DELETE_ACCESS: u32 = 0x0001_0000;
const INHERIT: u32 = OBJECT_INHERIT_ACE.0 | CONTAINER_INHERIT_ACE.0;

pub struct WindowsLoginFiles {
    root: File,
}

impl WindowsLoginFiles {
    pub fn open(path: &Path) -> Result<Self, WeftonError> {
        let (root, _) = open_root_by_handle(path)?;
        verify_ancestor_access(&root, path, false)?;
        Ok(Self { root })
    }

    pub fn identity(&self) -> Result<EntryIdentity, WeftonError> {
        identity_of(&self.root).map(|(identity, _)| identity)
    }

    pub fn open_directory(&self, name: &str) -> Result<(File, EntryIdentity), WeftonError> {
        check_leaf(name)?;
        let access = GENERIC_READ.0;
        let open = || nt_open_relative(&self.root, name, access, SHARE_READ_WRITE, 1, true, None);
        let file = match open() {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                with_owner_only_attributes(INHERIT, |attributes| {
                    match nt_open_relative(
                        &self.root,
                        name,
                        access,
                        SHARE_READ_WRITE,
                        2,
                        true,
                        Some(attributes.lpSecurityDescriptor),
                    ) {
                        Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                            open().map_err(io)
                        }
                        result => result.map_err(io),
                    }
                })?
            }
            Err(_) => return Err(error(ErrorCode::Forbidden)),
        };
        let (identity, _) = identity_of(&file)?;
        if identity.kind != EntryKind::Directory {
            return Err(error(ErrorCode::Forbidden));
        }
        verify_owner_only_for(&file, &super::current_sid()?, INHERIT as u8)?;
        Ok((file, identity))
    }

    pub fn has_private_credential(directory: &File, name: &str) -> Result<bool, WeftonError> {
        check_leaf(name)?;
        let file = match nt_open_relative(directory, name, GENERIC_READ.0, 1, 1, false, None) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(io(error)),
        };
        let (identity, links) = identity_of(&file)?;
        if identity.kind != EntryKind::File || links != 1 {
            return Err(error(ErrorCode::Forbidden));
        }
        crate::fs_login_windows::verify_owner_only(&file)?;
        if file.metadata().map_err(io)?.len() == 0 {
            return Err(error(ErrorCode::Forbidden));
        }
        Ok(true)
    }

    pub fn approval_identity(&self, name: &str) -> Result<Option<EntryIdentity>, WeftonError> {
        check_leaf(name)?;
        let file = match nt_open_relative(&self.root, name, GENERIC_READ.0, 1, 1, false, None) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(io(error)),
        };
        approval_file_identity(&file).map(Some)
    }

    pub fn publish(
        &self,
        name: &str,
        expected: Option<EntryIdentity>,
        contents: &[u8],
    ) -> Result<(), WeftonError> {
        check_leaf(name)?;
        let mut random = [0; 16];
        getrandom::fill(&mut random).map_err(io)?;
        let temporary = format!(".login-{}", super::hex(&random));
        let mut file = super::nt_create_relative_private(
            &self.root,
            &temporary,
            GENERIC_WRITE.0 | DELETE_ACCESS,
            FILE_SHARE_ALL,
            2,
        )?;
        let result = file
            .write_all(contents)
            .and_then(|()| file.sync_all())
            .map_err(io)
            .and_then(|()| {
                // The caller holds the root reservation across both identity reads.
                if self.approval_identity(name)? != expected {
                    return Err(error(ErrorCode::Conflict));
                }
                rename_by_handle(&file, &self.root, name)
            });
        if result.is_err() {
            delete_by_handle(&file)?;
        }
        result
    }

    pub fn revoke(&self, name: &str) -> Result<bool, WeftonError> {
        check_leaf(name)?;
        let file = match nt_open_relative(
            &self.root,
            name,
            GENERIC_READ.0 | DELETE_ACCESS,
            1,
            1,
            false,
            None,
        ) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(io(error)),
        };
        approval_file_identity(&file)?;
        delete_by_handle(&file)?;
        Ok(true)
    }
}

fn approval_file_identity(file: &File) -> Result<EntryIdentity, WeftonError> {
    let (identity, links) = identity_of(file)?;
    if identity.kind != EntryKind::File || links != 1 {
        return Err(error(ErrorCode::Forbidden));
    }
    Ok(identity)
}

fn check_leaf(name: &str) -> Result<(), WeftonError> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name
            .chars()
            .any(|ch| matches!(ch, '\\' | '/' | ':') || ch.is_control())
    {
        return Err(error(ErrorCode::InvalidInput));
    }
    Ok(())
}

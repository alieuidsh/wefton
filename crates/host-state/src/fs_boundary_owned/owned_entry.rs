//! Owned entries for the native filesystem boundary.
use super::DestinationRecord;
#[cfg(unix)]
use super::path_matches_file;
#[cfg(not(windows))]
use super::restore_stage;
#[cfg(not(windows))]
use crate::fs_boundary::existing_error;
#[cfg(windows)]
use crate::fs_boundary::win;
use crate::fs_boundary::{BoundaryLease, HostBoundary, io_error, unsafe_path};
use std::io::{Read, Write};
use std::path::PathBuf;
use wefton_foundation::core_error::WeftonError;
#[cfg(target_os = "linux")]
use wefton_state_ports::filesystem::LeaseOptions;
use wefton_state_ports::filesystem::{
    EntryIdentity, EntryKind, OwnedEntry, PinnedEntry, RenameDestination,
};
#[cfg(windows)]
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_READ_ATTRIBUTES,
};

pub(super) struct HostOwned {
    pub(super) lease: BoundaryLease,
    pub(super) identity: EntryIdentity,
    pub(super) boundary: HostBoundary,
    pub(super) relative: PathBuf,
}

impl Drop for HostOwned {
    fn drop(&mut self) {
        let key = std::ptr::from_ref(self).cast::<()>() as usize;
        if let Ok(mut entries) = self.boundary.registry.lock() {
            entries.remove(&key);
        }
    }
}

impl RenameDestination for HostOwned {}
impl OwnedEntry for HostOwned {
    fn identity(&self) -> EntryIdentity {
        self.identity.clone()
    }

    fn read_bounded(&self, max_bytes: usize) -> Result<Vec<u8>, WeftonError> {
        if self.identity.kind != EntryKind::File {
            return Err(unsafe_path());
        }
        self.lease.check()?;
        #[cfg(unix)]
        let file = crate::fs_identity::open_no_follow(&self.lease.path)
            .map_err(|error| io_error(&error))?;
        #[cfg(windows)]
        let file = self.lease.reopen(FILE_GENERIC_READ)?;
        let (actual, links) = crate::fs_identity::identity_of(&file)?;
        if links != 1 || !crate::fs_identity::same_entry(&actual, &self.identity) {
            return Err(unsafe_path());
        }
        let mut bytes = Vec::new();
        (&file)
            .take(max_bytes.saturating_add(1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|error| io_error(&error))?;
        if bytes.len() > max_bytes {
            return Err(io_error(&std::io::Error::other(
                "owned file exceeds size limit",
            )));
        }
        let (after, links) = crate::fs_identity::identity_of(&file)?;
        if links != 1 || !crate::fs_identity::same_entry(&after, &self.identity) {
            return Err(unsafe_path());
        }
        self.lease.check()?;
        Ok(bytes)
    }

    fn file_metadata(&self) -> Result<(std::time::SystemTime, u64), WeftonError> {
        if self.identity.kind != EntryKind::File {
            return Err(unsafe_path());
        }
        self.lease.check()?;
        #[cfg(unix)]
        let file = crate::fs_identity::open_no_follow(&self.lease.path)
            .map_err(|error| io_error(&error))?;
        #[cfg(windows)]
        let file = self.lease.reopen(FILE_READ_ATTRIBUTES)?;
        let (actual, links) = crate::fs_identity::identity_of(&file)?;
        if links != 1 || !crate::fs_identity::same_entry(&actual, &self.identity) {
            return Err(unsafe_path());
        }
        let metadata = file.metadata().map_err(|error| io_error(&error))?;
        Ok((
            metadata.modified().map_err(|error| io_error(&error))?,
            metadata.len(),
        ))
    }

    fn write(&mut self, bytes: &[u8], permissions: u32) -> Result<(), WeftonError> {
        if self.identity.kind != EntryKind::File {
            return Err(unsafe_path());
        }
        self.lease.check()?;
        #[cfg(target_os = "linux")]
        let mut file = {
            let fd = self.lease._handles.last().ok_or_else(unsafe_path)?;
            let name = self.lease.path.file_name().ok_or_else(unsafe_path)?;
            let flags = rustix::fs::OFlags::WRONLY
                | rustix::fs::OFlags::NOFOLLOW
                | rustix::fs::OFlags::CLOEXEC
                | rustix::fs::OFlags::NONBLOCK;
            let fd = rustix::fs::openat(fd.as_ref(), name, flags, rustix::fs::Mode::empty())
                .map_err(|e| io_error(&std::io::Error::from_raw_os_error(e.raw_os_error())))?;
            std::fs::File::from(fd)
        };
        #[cfg(all(windows, test))]
        crate::fs_boundary::swap_tests::run("write");
        #[cfg(windows)]
        let mut file = self.lease.reopen(FILE_GENERIC_WRITE)?;
        let (actual, links) = crate::fs_identity::identity_of(&file)?;
        if links != 1 || !crate::fs_identity::same_entry(&self.identity, &actual) {
            return Err(unsafe_path());
        }
        self.lease.check()?;
        file.set_len(0).map_err(|e| io_error(&e))?;
        #[cfg(unix)]
        {
            let written = file.write(bytes).map_err(|e| io_error(&e))?;
            if written != bytes.len() {
                return Err(io_error(&std::io::Error::new(
                    std::io::ErrorKind::WriteZero,
                    "incomplete owned entry write",
                )));
            }
        }
        #[cfg(windows)]
        file.write_all(bytes).map_err(|e| io_error(&e))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(std::fs::Permissions::from_mode(permissions))
                .map_err(|e| io_error(&e))?;
        }
        #[cfg(windows)]
        let _ = permissions;
        #[cfg(unix)]
        {
            self.lease.check_parents()?;
            let (after, links) = crate::fs_identity::identity_of(&file)?;
            if links != 1 || !crate::fs_identity::same_entry(&after, &self.identity) {
                return Err(unsafe_path());
            }
            path_matches_file(&self.lease.path, &self.identity)
        }
        #[cfg(windows)]
        self.lease.check()
    }

    fn rename(&mut self, destination: &mut dyn RenameDestination) -> Result<(), WeftonError> {
        let destination_key = std::ptr::from_ref(&*destination).cast::<()>() as usize;
        let target = self
            .boundary
            .registry
            .lock()
            .map_err(|_| unsafe_path())?
            .get(&destination_key)
            .cloned()
            .ok_or_else(unsafe_path)?;
        if target.relative == self.relative {
            return Err(unsafe_path());
        }
        self.lease.check()?;
        target.lease.check_parents()?;
        let absent = target.lease.identity().is_none();
        if absent {
            #[cfg(windows)]
            BoundaryLease::require_absent(target.lease.parent()?, target.lease.name()?)?;
            #[cfg(not(windows))]
            match std::fs::symlink_metadata(&target.lease.path) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Ok(_) => return Err(existing_error()),
                Err(error) => return Err(io_error(&error)),
            }
        } else {
            target.lease.check()?;
        }
        #[cfg(target_os = "linux")]
        {
            let from = self.lease._handles.last().ok_or_else(unsafe_path)?;
            let to = target.lease._handles.last().ok_or_else(unsafe_path)?;
            let from_name = self.lease.path.file_name().ok_or_else(unsafe_path)?;
            let to_name = target.lease.path.file_name().ok_or_else(unsafe_path)?;
            let result = if absent {
                rustix::fs::renameat_with(
                    from.as_ref(),
                    from_name,
                    to.as_ref(),
                    to_name,
                    rustix::fs::RenameFlags::NOREPLACE,
                )
            } else {
                rustix::fs::renameat(from.as_ref(), from_name, to.as_ref(), to_name)
            };
            result.map_err(|error| {
                let error = std::io::Error::from_raw_os_error(error.raw_os_error());
                if absent && error.kind() == std::io::ErrorKind::AlreadyExists {
                    existing_error()
                } else {
                    io_error(&error)
                }
            })?;
        }
        #[cfg(windows)]
        let mut registry = self.boundary.registry.lock().map_err(|_| unsafe_path())?;
        #[cfg(windows)]
        let lease = self.lease.rename_to(&target.lease)?;
        #[cfg(target_os = "linux")]
        let lease = self.boundary.make_lease(
            &target.relative,
            &LeaseOptions {
                allow_missing: false,
                directory: false,
            },
        )?;
        // Windows rename_to verifies the installed name against the still-open
        // source. Keep its refreshed identity for future, unpinned reopens.
        #[cfg(windows)]
        {
            self.identity = lease.identity().ok_or_else(unsafe_path)?;
        }
        #[cfg(target_os = "linux")]
        if !matches!(lease.identity(), Some(ref identity) if crate::fs_identity::same_entry(identity, &self.identity))
        {
            return Err(unsafe_path());
        }
        let key = std::ptr::from_ref(&*self).cast::<()>() as usize;
        #[cfg(target_os = "linux")]
        let mut registry = self.boundary.registry.lock().map_err(|_| unsafe_path())?;
        registry.remove(&destination_key);
        registry.insert(
            key,
            DestinationRecord {
                lease: lease.clone(),
                relative: target.relative.clone(),
            },
        );
        self.relative = target.relative;
        self.lease = lease;
        Ok(())
    }

    fn sync(&mut self) -> Result<(), WeftonError> {
        if self.identity.kind != EntryKind::File {
            return Err(unsafe_path());
        }
        self.lease.check()?;
        #[cfg(target_os = "linux")]
        {
            let parent = self.lease._handles.last().ok_or_else(unsafe_path)?;
            let name = self.lease.path.file_name().ok_or_else(unsafe_path)?;
            let flags = rustix::fs::OFlags::RDONLY
                | rustix::fs::OFlags::NOFOLLOW
                | rustix::fs::OFlags::CLOEXEC
                | rustix::fs::OFlags::NONBLOCK;
            let fd = rustix::fs::openat(parent.as_ref(), name, flags, rustix::fs::Mode::empty())
                .map_err(|e| io_error(&std::io::Error::from_raw_os_error(e.raw_os_error())))?;
            let file = std::fs::File::from(fd);
            let (actual, links) = crate::fs_identity::identity_of(&file)?;
            if links != 1 || !crate::fs_identity::same_entry(&self.identity, &actual) {
                return Err(unsafe_path());
            }
            file.sync_all().map_err(|e| io_error(&e))?;
            rustix::fs::fsync(parent.as_ref())
                .map_err(|e| io_error(&std::io::Error::from_raw_os_error(e.raw_os_error())))?;
        }
        #[cfg(windows)]
        {
            self.lease
                .reopen(FILE_GENERIC_WRITE)?
                .sync_all()
                .map_err(|e| io_error(&e))?;
            self.lease.sync_parent()?;
        }
        self.lease.check()
    }

    fn remove(self: Box<Self>) -> Result<(), WeftonError> {
        self.remove_with(|| {})
    }
}
impl HostOwned {
    #[cfg(windows)]
    pub(super) fn remove_with<F: FnOnce()>(
        self: Box<Self>,
        before_stage: F,
    ) -> Result<(), WeftonError> {
        self.lease.check()?;
        before_stage();
        self.lease.check()?;
        if self.lease.identity().as_ref() != Some(&self.identity) {
            return Err(unsafe_path());
        }
        // Opening for DELETE pins the leaf and prevents Windows from
        // renaming its parent. This is the last point a swap can succeed.
        #[cfg(test)]
        crate::fs_boundary::swap_tests::run("remove");
        let file = self.lease.reopen(DELETE)?;
        win::remove(&file)?;
        drop(file);
        #[cfg(test)]
        crate::fs_boundary::swap_tests::run("removed");
        self.lease.check_parents()?;
        self.lease.sync_parent()
    }
    #[cfg(not(windows))]
    fn sync_parent(&self) -> Result<(), WeftonError> {
        #[cfg(target_os = "linux")]
        {
            let parent = self.lease._handles.last().ok_or_else(unsafe_path)?;
            rustix::fs::fsync(parent.as_ref())
                .map_err(|e| io_error(&std::io::Error::from_raw_os_error(e.raw_os_error())))
        }
    }

    #[cfg(not(windows))]
    pub(super) fn remove_with<F>(self: Box<Self>, before_stage: F) -> Result<(), WeftonError>
    where
        F: FnOnce(),
    {
        self.lease.check()?;
        before_stage();
        let source = &self.lease.path;
        #[cfg(target_os = "linux")]
        let name = source.file_name().ok_or_else(unsafe_path)?;
        let parent = source.parent().ok_or_else(unsafe_path)?;
        let mut random = [0_u8; 16];
        getrandom::fill(&mut random).map_err(|_| unsafe_path())?;
        let mut temporary = String::from(".wefton-");
        for byte in random {
            use std::fmt::Write as _;
            write!(&mut temporary, "{byte:02x}").map_err(|_| unsafe_path())?;
        }
        let staged = parent.join(&temporary);
        #[cfg(target_os = "linux")]
        {
            let fd = self.lease._handles.last().ok_or_else(unsafe_path)?;
            rustix::fs::renameat_with(
                fd.as_ref(),
                name,
                fd.as_ref(),
                temporary.as_str(),
                rustix::fs::RenameFlags::NOREPLACE,
            )
            .map_err(|e| io_error(&std::io::Error::from_raw_os_error(e.raw_os_error())))?;
        }
        let (actual, links) = match crate::fs_identity::open_entry(&staged) {
            Ok(Some(value)) => value,
            _ => {
                crate::fs_boundary_tree::restore_unopened_at(&self.lease, source, &staged, false)?;
                return Err(unsafe_path());
            }
        };
        if !crate::fs_identity::same_entry(&self.identity, &actual)
            || (actual.kind == EntryKind::File && links != 1)
        {
            crate::fs_boundary_tree::restore_unopened_at(&self.lease, source, &staged, false)?;
            return Err(unsafe_path());
        }
        #[cfg(target_os = "linux")]
        let result = {
            let fd = self.lease._handles.last().ok_or_else(unsafe_path)?;
            let flags = if self.identity.kind == EntryKind::Directory {
                rustix::fs::AtFlags::REMOVEDIR
            } else {
                rustix::fs::AtFlags::empty()
            };
            rustix::fs::unlinkat(fd.as_ref(), temporary.as_str(), flags)
                .map_err(|e| std::io::Error::from_raw_os_error(e.raw_os_error()))
        };
        if let Err(error) = result {
            restore_stage(&self.lease, &staged, &actual)?;
            return Err(io_error(&error));
        }
        self.sync_parent()?;
        self.lease.check_parents()
    }
}

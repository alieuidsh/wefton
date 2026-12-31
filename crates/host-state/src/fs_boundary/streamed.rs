//! Files read and written piece by piece, with the same identity checks as whole ones.
//! 逐段讀寫檔案，身分檢查與整份讀寫相同。

use super::{BoundaryLease, HostBoundary, PathRefusal, io_error_at};
use std::path::Path;
use wefton_foundation::core_error::{ErrorCode, WeftonError, wefton_error};
use wefton_state_ports::filesystem::{EntryIdentity, EntryKind, LeaseOptions, PinnedEntry};

/// A file opened for piece-by-piece reads, its lease held until the read ends.
pub(super) struct LeasedRead {
    _lease: BoundaryLease,
    file: std::fs::File,
}

impl std::io::Read for LeasedRead {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.file.read(buf)
    }
}

impl HostBoundary {
    /// Run `read` on the leased file, checked to be the same entry before and after.
    pub(super) fn checked_read<T>(
        &self,
        relative: &Path,
        read: impl FnOnce(&std::fs::File) -> Result<T, WeftonError>,
    ) -> Result<T, WeftonError> {
        let (opened, expected) = self.open_regular(relative)?;
        let value = read(&opened.file)?;
        check_file(&opened.file, opened._lease.named_path(), &expected)?;
        opened._lease.check()?;
        Ok(value)
    }

    /// Open a file for piece-by-piece reads, checked to be the same entry before
    /// the first byte. The lease stays held for the whole read; the caller
    /// re-checks the entry after the copy, as `checked_read` would.
    pub(super) fn open_read_checked(&self, relative: &Path) -> Result<LeasedRead, WeftonError> {
        self.open_regular(relative).map(|(opened, _)| opened)
    }

    fn open_regular(&self, relative: &Path) -> Result<(LeasedRead, EntryIdentity), WeftonError> {
        let lease = self.make_lease(
            relative,
            &LeaseOptions {
                allow_missing: false,
                directory: false,
            },
        )?;
        let named = lease.named_path();
        let expected = lease
            .identity()
            .filter(|entry| entry.kind == EntryKind::File)
            .ok_or_else(|| PathRefusal::FileRequired.at(named))?;
        #[cfg(all(test, windows))]
        super::swap_tests::run("read");
        #[cfg(windows)]
        let file = lease.reopen(windows_sys::Win32::Storage::FileSystem::FILE_GENERIC_READ)?;
        #[cfg(not(windows))]
        let file = crate::fs_identity::open_no_follow(&lease.path).map_err(|error| {
            let refusal = if error.raw_os_error() == Some(libc::ELOOP) {
                PathRefusal::Link
            } else {
                PathRefusal::Changed
            };
            refusal.at(named)
        })?;
        check_file(&file, named, &expected)?;
        lease.check()?;
        Ok((
            LeasedRead {
                _lease: lease,
                file,
            },
            expected,
        ))
    }

    #[cfg(not(windows))]
    pub(super) fn create_from(
        &self,
        relative: &Path,
        source: &mut dyn std::io::Read,
        permissions: u32,
    ) -> Result<(Box<dyn wefton_state_ports::filesystem::OwnedEntry>, u64), WeftonError> {
        let mut written = 0;
        let entry = crate::fs_boundary_owned::create_filled(self, relative, permissions, |file| {
            written = std::io::copy(source, file)?;
            Ok(())
        })?;
        Ok((entry, written))
    }
    pub(super) fn digest_checked(
        &self,
        relative: &Path,
        max_bytes: u64,
    ) -> Result<(u64, String), WeftonError> {
        use sha2::Digest;
        use std::io::Read;
        self.checked_read(relative, |file| {
            if file
                .metadata()
                .map_err(|error| io_error_at(relative, &error))?
                .len()
                > max_bytes
            {
                return Err(wefton_error(
                    ErrorCode::LimitExceeded,
                    "file is larger than allowed",
                    &Default::default(),
                    &wefton_foundation::redact::held_value_registry(),
                ));
            }
            let mut hash = sha2::Sha256::new();
            let mut reader = file.take(max_bytes.saturating_add(1));
            let mut block = vec![0_u8; 128 * 1024];
            let mut length = 0_u64;
            loop {
                let count = reader
                    .read(&mut block)
                    .map_err(|e| io_error_at(relative, &e))?;
                if count == 0 {
                    break;
                }
                length += count as u64;
                hash.update(&block[..count]);
            }
            if length > max_bytes {
                return Err(wefton_error(
                    ErrorCode::LimitExceeded,
                    "file is larger than allowed",
                    &Default::default(),
                    &wefton_foundation::redact::held_value_registry(),
                ));
            }
            let hex = hash
                .finalize()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            Ok((length, hex))
        })
    }
}

fn check_file(
    file: &std::fs::File,
    named: &Path,
    expected: &EntryIdentity,
) -> Result<(), WeftonError> {
    let (actual, links) = crate::fs_identity::identity_of_at(file, named)?;
    if actual.kind == EntryKind::File && links != 1 {
        return Err(PathRefusal::HardLink.at(named));
    }
    if !crate::fs_identity::same_entry(expected, &actual) {
        return Err(PathRefusal::Changed.at(named));
    }
    Ok(())
}

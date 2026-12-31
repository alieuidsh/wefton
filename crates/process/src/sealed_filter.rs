//! One syscall filter for one spawn: the product's filter program in a
//! sealed memfd, named in `--seccomp <fd>`. Every bubblewrap sandbox
//! wefton starts carries one, and the launch functions take it as a
//! parameter next to the limits, so no call can start a sandbox without
//! either.
//!
//! Hardened for every holder: the memfd never sits on fd 9 or below (a
//! scoped launch reserves the low numbers for its own holder fds), the
//! file is rewound after writing so request-path launches without a
//! `pre_exec` rewind read the program from the start, and the memfd
//! carries real seals against later writes.

use std::os::fd::{AsRawFd, OwnedFd};
use wefton_execution_ports::process::{ControlFdPurpose, InheritedFd};

/// A created filter file for one spawn: a sealed memfd holding
/// [`program()`](wefton_foundation::seccomp_filter::program). The file must
/// stay open until the child is spawned; [`SealedFilter::arm`] rewinds it
/// and clears close-on-exec in the child, so a spawn that is retried
/// replays the same bytes.
#[derive(Debug)]
pub struct SealedFilter {
    file: std::fs::File,
}

impl SealedFilter {
    /// Write the product filter program to a new sealed memfd, rewound to
    /// the start. Fails closed when this processor has no program or the
    /// file cannot be made.
    pub fn create() -> std::io::Result<Self> {
        use std::io::{Seek, Write};
        use std::os::fd::FromRawFd;
        let program = wefton_foundation::seccomp_filter::program();
        if program.is_empty() {
            return Err(std::io::Error::from(std::io::ErrorKind::Unsupported));
        }
        let name = c"wefton-seccomp".as_ptr();
        // SAFETY: memfd_create with a NUL-terminated name returns a new owned
        // fd or -1.
        #[allow(unsafe_code)]
        let fd = unsafe { libc::memfd_create(name, libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: fd is owned; on success raise_fd_above hands back the
        // same fd or a dup above the floor and closes the original.
        #[allow(unsafe_code)]
        let fd = unsafe { raise_fd_above(fd, LOWEST_FILTER_FD)? };
        // SAFETY: fd is the owned memfd from above.
        #[allow(unsafe_code)]
        let mut file = unsafe { std::fs::File::from_raw_fd(fd) };
        file.write_all(&program)?;
        file.rewind()?;
        // SAFETY: fcntl seals only change what later writers may do to this
        // memfd; the bytes are already written and the offset is rewound.
        #[allow(unsafe_code)]
        if unsafe {
            libc::fcntl(
                file.as_raw_fd(),
                libc::F_ADD_SEALS,
                libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_WRITE,
            )
        } < 0
        {
            return Err(std::io::Error::last_os_error());
        }
        Ok(Self { file })
    }

    /// The fd number to name in `--seccomp <fd>`.
    pub fn fd_number(&self) -> String {
        self.file.as_raw_fd().to_string()
    }

    /// The raw fd, for launch paths that inherit the filter through their
    /// own combined `pre_exec` hook instead of [`SealedFilter::arm`]. The
    /// hook must rewind it and clear close-on-exec, exactly like `arm`.
    pub fn raw_fd(&self) -> std::os::fd::RawFd {
        self.file.as_raw_fd()
    }

    /// A second handle to the filter program for the fd registry behind
    /// request-path launches: close-on-exec, independently closable,
    /// numbered above the scope fds like the original. The offset is
    /// shared with the original (rewound at creation): one launch reads
    /// it once.
    pub fn duplicate(&self) -> std::io::Result<OwnedFd> {
        use std::os::fd::FromRawFd;
        // SAFETY: the filter fd is open; F_DUPFD_CLOEXEC returns a new owned
        // fd at or above the floor, or -1.
        #[allow(unsafe_code)]
        let dup = unsafe {
            libc::fcntl(
                self.file.as_raw_fd(),
                libc::F_DUPFD_CLOEXEC,
                LOWEST_FILTER_FD,
            )
        };
        if dup < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: dup is the new owned fd from the call above.
        #[allow(unsafe_code)]
        Ok(unsafe { OwnedFd::from_raw_fd(dup) })
    }

    /// Inherit the filter in `command`'s child: rewind (a retried spawn
    /// replays the bytes) and clear close-on-exec. Only async-signal-safe
    /// calls run before exec. Install after any scope wrap: the wrap
    /// rebuilds the command and drops earlier hooks.
    pub fn arm(&self, command: &mut std::process::Command) {
        arm_fd(self.file.as_raw_fd(), command);
    }

    /// [`SealedFilter::arm`], with the filter open as long as `command`.
    pub(crate) fn give(self: std::sync::Arc<Self>, command: &mut std::process::Command) {
        use std::os::unix::process::CommandExt;
        self.arm(command);
        // SAFETY: the hook does nothing; it only owns the file.
        #[allow(unsafe_code)]
        unsafe {
            command.pre_exec(move || {
                let _ = &self;
                Ok(())
            });
        }
    }
}

/// A filter file lent through the process fd registry until dropped: for a
/// start by request, whose child inherits [`LentFilter::fd`].
#[derive(Debug)]
pub struct LentFilter(InheritedFd);

impl LentFilter {
    pub fn create() -> std::io::Result<Self> {
        Self::of(&SealedFilter::create()?)
    }

    pub(crate) fn of(filter: &SealedFilter) -> std::io::Result<Self> {
        use crate::process_group::controls;
        let source = controls::register(filter.duplicate()?)?;
        let Some(target) = controls::fd_number(&source).filter(|target| *target >= 3) else {
            controls::unregister(&source);
            return Err(std::io::ErrorKind::InvalidInput.into());
        };
        Ok(Self(InheritedFd {
            target,
            source,
            purpose: ControlFdPurpose::SeccompFilter,
        }))
    }

    /// `--seccomp <fd>`, the first words of a sandbox.
    pub fn words(&self) -> [String; 2] {
        ["--seccomp".to_owned(), self.0.target.to_string()]
    }

    pub fn fd(&self) -> InheritedFd {
        self.0.clone()
    }

    /// Inherit the filter in a command started directly.
    pub fn arm(&self, command: &mut std::process::Command) {
        // The number came from a live descriptor, so it fits.
        if let Ok(fd) = std::os::fd::RawFd::try_from(self.0.target) {
            arm_fd(fd, command);
        }
    }
}

impl Drop for LentFilter {
    fn drop(&mut self) {
        crate::process_group::controls::unregister(&self.0.source);
    }
}

/// Inherit the open filter file `fd` in `command`'s child: rewind and
/// clear close-on-exec. Shared by [`SealedFilter::arm`] and the lent
/// registry duplicate behind request-path launches.
fn arm_fd(fd: std::os::fd::RawFd, command: &mut std::process::Command) {
    use std::os::unix::process::CommandExt;
    let parent = crate::die_with_parent::parent_pid();
    // SAFETY: the death signal, the parent check, lseek and fcntl are
    // async-signal-safe and only touch the child and fd.
    #[allow(unsafe_code)]
    unsafe {
        command.pre_exec(move || {
            // The death signal is set before exec and the parent
            // checked afterwards: no gap stays.
            crate::die_with_parent::arm_in_child(parent)?;
            if libc::lseek(fd, 0, libc::SEEK_SET) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

/// A scoped launch reserves the low numbers for its own holder fds (fd 9
/// today); the filter never sits on 9 or below, so a scope fd can never
/// be mistaken for it.
const LOWEST_FILTER_FD: std::os::raw::c_int = 10;

/// Move an owned fd at or above `floor`, duping it when it sits below.
/// On success the caller owns the returned fd and the original is gone
/// (duped or passed through); on failure nothing is owned anymore.
///
/// # Safety
/// `fd` must be an owned open fd.
#[allow(unsafe_code)]
unsafe fn raise_fd_above(
    fd: std::os::raw::c_int,
    floor: std::os::raw::c_int,
) -> std::io::Result<std::os::raw::c_int> {
    if fd >= floor {
        return Ok(fd);
    }
    // SAFETY: fd is open and owned; F_DUPFD_CLOEXEC dups it to the
    // lowest free number at or above floor.
    let above = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, floor) };
    // SAFETY: fd is owned; it closes here either way.
    unsafe {
        libc::close(fd);
    }
    if above < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(above)
}

#[cfg(test)]
mod sealed_filter_tests {
    use super::{LOWEST_FILTER_FD, SealedFilter, raise_fd_above};

    /// The dup path moves a fd below the floor above it and closes it.
    #[allow(unsafe_code)]
    #[test]
    fn raise_fd_above_dups_a_low_fd() {
        use std::os::fd::{AsRawFd, FromRawFd};
        let file = std::fs::File::open("/dev/null").unwrap();
        let fd = file.as_raw_fd();
        std::mem::forget(file);
        // One above the fd itself: the dup path always runs, whatever
        // number the process handed out.
        let floor = fd + 1;
        // SAFETY: fd is the owned open /dev/null from above.
        let raised = unsafe { raise_fd_above(fd, floor) }.unwrap();
        assert!(raised >= floor, "fd stayed low: {raised}");
        assert_ne!(raised, fd, "no dup happened");
        // SAFETY: the original is closed; F_GETFD on it must fail.
        let get = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        assert!(get < 0, "the low original stayed open");
        // SAFETY: raised is owned and open.
        let _ = unsafe { std::fs::File::from_raw_fd(raised) };
    }

    /// A fd already above the floor passes through untouched.
    #[allow(unsafe_code)]
    #[test]
    fn raise_fd_above_keeps_a_high_fd() {
        use std::os::fd::{AsRawFd, FromRawFd};
        let file = std::fs::File::open("/dev/null").unwrap();
        let fd = file.as_raw_fd();
        std::mem::forget(file);
        // SAFETY: fd is the owned open /dev/null from above.
        let kept = unsafe { raise_fd_above(fd, 0) }.unwrap();
        assert_eq!(kept, fd);
        // SAFETY: kept is owned and open.
        let _ = unsafe { std::fs::File::from_raw_fd(kept) };
    }

    /// Created filters never sit on 9 or below.
    #[test]
    fn created_filters_sit_above_the_scope_fds() {
        use std::os::fd::AsRawFd;
        let file = std::fs::File::open("/dev/null").unwrap();
        let _ = file.as_raw_fd();
        for _ in 0..8 {
            let filter = SealedFilter::create().unwrap();
            assert!(
                filter.file.as_raw_fd() >= LOWEST_FILTER_FD,
                "filter on a scope fd number"
            );
        }
    }

    /// The created file reads the program from the start: request-path
    /// launches inherit it with no rewind of their own.
    #[test]
    fn created_filter_reads_the_program_from_the_start() {
        use std::io::Read;
        let filter = SealedFilter::create().unwrap();
        let mut bytes = Vec::new();
        let mut reader = &filter.file;
        reader.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, wefton_foundation::seccomp_filter::program());
        assert!(!bytes.is_empty(), "empty filter program");
    }

    /// The memfd is really sealed: growing, shrinking, and writing fail.
    #[allow(unsafe_code)]
    #[test]
    fn created_filter_is_sealed() {
        use std::io::Write;
        use std::os::fd::AsRawFd;
        let mut filter = SealedFilter::create().unwrap();
        assert!(
            filter.file.write_all(&[0]).is_err(),
            "filter still writable"
        );
        // SAFETY: fcntl seal queries only read the memfd's flags.
        let seals = unsafe { libc::fcntl(filter.file.as_raw_fd(), libc::F_GET_SEALS) };
        assert!(seals >= 0, "seal query failed");
        assert_ne!(
            seals & (libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_WRITE),
            0,
            "no seals set: {seals}"
        );
    }

    /// A duplicate reads the same program from the start and closes
    /// independently of the original.
    #[allow(unsafe_code)]
    #[test]
    fn duplicate_reads_the_program_and_closes_alone() {
        use std::io::Read;
        use std::os::fd::AsRawFd;
        let filter = SealedFilter::create().unwrap();
        let dup = filter.duplicate().unwrap();
        assert_ne!(dup.as_raw_fd(), filter.file.as_raw_fd());
        assert!(
            dup.as_raw_fd() >= LOWEST_FILTER_FD,
            "duplicate on a scope fd number"
        );
        let mut bytes = Vec::new();
        std::fs::File::from(dup).read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, wefton_foundation::seccomp_filter::program());
        // The offset is shared, so the read spent it; the original is
        // still open, checked by descriptor, not by reading.
        // SAFETY: fcntl only queries the open original.
        let get = unsafe { libc::fcntl(filter.file.as_raw_fd(), libc::F_GETFD) };
        assert!(get >= 0, "the original closed with the duplicate");
    }
}

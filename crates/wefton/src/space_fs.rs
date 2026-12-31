//! Host-side file operations inside directories a sandboxed guest can
//! write (a browser space, its socket directory).
//!
//! Every path is resolved beneath an opened directory handle and no
//! symbolic link is followed at any component, a dangling one included,
//! so a link the guest plants can never send a host read, write or
//! connect outside the directory. Paths are never canonicalized and then
//! opened. On Linux this is `openat2` with `RESOLVE_BENEATH |
//! RESOLVE_NO_SYMLINKS`, or an `O_NOFOLLOW` walk per component where
//! `openat2` is unavailable. On other platforms every component is
//! checked to be neither a link nor a reparse point before use.

use std::ffi::OsString;
use std::fs::File;
use std::io;
use std::path::{Component, Path, PathBuf};

/// What one directory entry is, without following it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum EntryKind {
    File,
    Dir,
    /// A link, reparse point, socket, device or anything else: never
    /// followed, never copied.
    Other,
}

fn escape(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!("{} is a link or leaves the directory", path.display()),
    )
}

/// Refuse anything but plain names: no root, no `.` or `..`, not empty.
pub fn plain_relative(rel: &Path) -> io::Result<()> {
    let mut any = false;
    for part in rel.components() {
        match part {
            Component::Normal(_) => any = true,
            _ => return Err(escape(rel)),
        }
    }
    if any { Ok(()) } else { Err(escape(rel)) }
}

/// One directory opened for beneath-only access.
pub struct SpaceDir {
    path: PathBuf,
    #[cfg(target_os = "linux")]
    fd: std::os::fd::OwnedFd,
}

impl SpaceDir {
    /// The lexical path of this directory (for messages and arguments).
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Open `root` itself. Its ancestors belong to the host; the final
    /// component must be a real directory, not a link.
    pub fn open_root(root: &Path) -> io::Result<SpaceDir> {
        imp::open_root(root)
    }

    /// Open the directory `rel` beneath this one, creating missing
    /// components (mode 0700 on Unix) when `create` is set.
    pub fn dir(&self, rel: &Path, create: bool) -> io::Result<SpaceDir> {
        plain_relative(rel)?;
        let mut current: Option<SpaceDir> = None;
        for part in rel.components() {
            let name = Path::new(part.as_os_str());
            let parent = current.as_ref().unwrap_or(self);
            if create {
                imp::mkdir(parent, name)?;
            }
            current = Some(imp::open_dir(parent, name)?);
        }
        current.ok_or_else(|| escape(rel))
    }

    /// Create a new file `rel` beneath this directory. An existing
    /// entry of that name (file, link or anything else) is refused.
    pub fn create_new(&self, rel: &Path, mode: u32) -> io::Result<File> {
        plain_relative(rel)?;
        let (parent, name) = self.parent_of(rel, true)?;
        imp::create_new(parent.as_ref().unwrap_or(self), name, mode)
    }

    /// Write `bytes` as the file `name` directly in this directory and
    /// return its path. The bytes go to a fresh file first, which then
    /// replaces `name`: whatever sat at `name` (a planted link included)
    /// is replaced, never followed.
    pub fn write_replace(&self, name: &Path, bytes: &[u8], mode: u32) -> io::Result<PathBuf> {
        use std::io::Write as _;
        plain_relative(name)?;
        if name.components().count() != 1 {
            return Err(escape(name));
        }
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let mut last_error = None;
        for _ in 0..16 {
            let temp = PathBuf::from(format!(
                ".wefton-tmp-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            let mut file = match self.create_new(&temp, mode) {
                Ok(file) => file,
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    last_error = Some(error);
                    continue;
                }
                Err(error) => return Err(error),
            };
            let written = file.write_all(bytes).and_then(|()| file.sync_all());
            drop(file);
            if let Err(error) = written.and_then(|()| imp::rename(self, &temp, name)) {
                let _ = imp::remove_file(self, &temp);
                return Err(error);
            }
            return Ok(self.path.join(name));
        }
        Err(last_error.unwrap_or_else(|| escape(name)))
    }

    /// Open an existing regular file `rel` beneath this directory for reading.
    pub fn open_file(&self, rel: &Path) -> io::Result<File> {
        plain_relative(rel)?;
        let (parent, name) = self.parent_of(rel, false)?;
        imp::open_file(parent.as_ref().unwrap_or(self), name)
    }

    /// What `rel` is beneath this directory, without following it.
    /// A missing entry is `Ok(None)`; a link anywhere on the way is an error.
    pub fn kind(&self, rel: &Path) -> io::Result<Option<EntryKind>> {
        plain_relative(rel)?;
        let (parent, name) = match self.parent_of(rel, false) {
            Ok(found) => found,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        imp::kind(parent.as_ref().unwrap_or(self), name)
    }

    /// Entries of this directory, each with its kind (links reported,
    /// never followed), sorted by name.
    pub fn entries(&self) -> io::Result<Vec<(OsString, EntryKind)>> {
        let mut out = imp::entries(self)?;
        out.sort();
        Ok(out)
    }

    fn parent_of<'a>(
        &self,
        rel: &'a Path,
        create: bool,
    ) -> io::Result<(Option<SpaceDir>, &'a Path)> {
        let name = rel.file_name().map(Path::new).ok_or_else(|| escape(rel))?;
        match rel.parent().filter(|parent| !parent.as_os_str().is_empty()) {
            Some(parent) => Ok((Some(self.dir(parent, create)?), name)),
            None => Ok((None, name)),
        }
    }
}

/// Connect to the Unix socket `name` inside `dir` without following a
/// link: the socket is opened beneath the directory with no link
/// resolution, must be a socket, and is connected through that handle.
#[cfg(target_os = "linux")]
pub fn connect_socket(dir: &Path, name: &Path) -> io::Result<std::os::unix::net::UnixStream> {
    plain_relative(name)?;
    let dir = SpaceDir::open_root(dir)?;
    imp::connect_socket(&dir, name)
}

#[cfg(target_os = "linux")]
mod imp {
    use super::{EntryKind, SpaceDir, escape};
    use std::ffi::{CString, OsString};
    use std::fs::File;
    use std::io;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    fn cstr(path: &Path) -> io::Result<CString> {
        CString::new(path.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path holds a NUL byte"))
    }

    fn owned(fd: libc::c_long) -> io::Result<OwnedFd> {
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        #[allow(unsafe_code)]
        // SAFETY: a fresh descriptor returned by the kernel, owned here only.
        Ok(unsafe { OwnedFd::from_raw_fd(fd as RawFd) })
    }

    /// `openat2` beneath `dir` with no link resolution at any component;
    /// where the call is unavailable, an `O_NOFOLLOW` walk per component.
    fn open_beneath(dir: RawFd, rel: &Path, flags: libc::c_int, mode: u32) -> io::Result<OwnedFd> {
        let name = cstr(rel)?;
        #[allow(unsafe_code)]
        // SAFETY: `open_how` is plain data; zero is a valid value for every field.
        let mut how: libc::open_how = unsafe { std::mem::zeroed() };
        how.flags = (flags | libc::O_CLOEXEC | libc::O_NOFOLLOW) as u64;
        how.mode = if flags & libc::O_CREAT != 0 {
            u64::from(mode)
        } else {
            0
        };
        how.resolve =
            libc::RESOLVE_BENEATH | libc::RESOLVE_NO_SYMLINKS | libc::RESOLVE_NO_MAGICLINKS;
        #[allow(unsafe_code)]
        // SAFETY: valid descriptor, NUL-terminated path and a correctly
        // sized `open_how`; the result is checked below.
        let fd = unsafe {
            libc::syscall(
                libc::SYS_openat2,
                dir,
                name.as_ptr(),
                &how as *const libc::open_how,
                std::mem::size_of::<libc::open_how>(),
            )
        };
        match owned(fd) {
            Err(error) if matches!(error.raw_os_error(), Some(libc::ENOSYS | libc::EPERM)) => {
                walk_nofollow(dir, rel, flags, mode)
            }
            other => other.map_err(|error| refine(error, rel)),
        }
    }

    fn refine(error: io::Error, rel: &Path) -> io::Error {
        match error.raw_os_error() {
            Some(libc::ELOOP | libc::EXDEV) => escape(rel),
            _ => error,
        }
    }

    fn walk_nofollow(dir: RawFd, rel: &Path, flags: libc::c_int, mode: u32) -> io::Result<OwnedFd> {
        super::plain_relative(rel)?;
        let parts: Vec<_> = rel.components().collect();
        let mut current: Option<OwnedFd> = None;
        for (index, part) in parts.iter().enumerate() {
            let at = current.as_ref().map_or(dir, AsRawFd::as_raw_fd);
            let name = cstr(Path::new(part.as_os_str()))?;
            let last = index + 1 == parts.len();
            let step_flags = if last {
                flags | libc::O_CLOEXEC | libc::O_NOFOLLOW
            } else {
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW
            };
            #[allow(unsafe_code)]
            // SAFETY: valid descriptor and NUL-terminated name.
            let fd = unsafe { libc::openat(at, name.as_ptr(), step_flags, mode as libc::c_uint) };
            current = Some(owned(fd.into()).map_err(|error| refine(error, rel))?);
        }
        current.ok_or_else(|| escape(rel))
    }

    fn stat(fd: RawFd) -> io::Result<libc::stat> {
        #[allow(unsafe_code)]
        // SAFETY: `stat` is plain data filled by the kernel.
        let mut out: libc::stat = unsafe { std::mem::zeroed() };
        #[allow(unsafe_code)]
        // SAFETY: valid descriptor and a valid output buffer.
        if unsafe { libc::fstat(fd, &mut out) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(out)
    }

    pub(super) fn open_root(root: &Path) -> io::Result<SpaceDir> {
        let name = cstr(root)?;
        #[allow(unsafe_code)]
        // SAFETY: NUL-terminated path; the result is checked.
        let fd = unsafe {
            libc::open(
                name.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        let fd = owned(fd.into()).map_err(|error| refine(error, root))?;
        Ok(SpaceDir {
            path: root.to_path_buf(),
            fd,
        })
    }

    pub(super) fn mkdir(parent: &SpaceDir, name: &Path) -> io::Result<()> {
        let c_name = cstr(name)?;
        #[allow(unsafe_code)]
        // SAFETY: valid descriptor and NUL-terminated name; `mkdirat`
        // never follows a link at the final component.
        let made = unsafe { libc::mkdirat(parent.fd.as_raw_fd(), c_name.as_ptr(), 0o700) };
        if made == 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.kind() == io::ErrorKind::AlreadyExists {
            return Ok(());
        }
        Err(error)
    }

    pub(super) fn open_dir(parent: &SpaceDir, name: &Path) -> io::Result<SpaceDir> {
        let fd = open_beneath(
            parent.fd.as_raw_fd(),
            name,
            libc::O_RDONLY | libc::O_DIRECTORY,
            0,
        )
        .map_err(|error| {
            if error.raw_os_error() == Some(libc::ENOTDIR) {
                escape(&parent.path.join(name))
            } else {
                error
            }
        })?;
        Ok(SpaceDir {
            path: parent.path.join(name),
            fd,
        })
    }

    pub(super) fn create_new(parent: &SpaceDir, name: &Path, mode: u32) -> io::Result<File> {
        let fd = open_beneath(
            parent.fd.as_raw_fd(),
            name,
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
            mode,
        )?;
        Ok(File::from(fd))
    }

    pub(super) fn rename(dir: &SpaceDir, from: &Path, to: &Path) -> io::Result<()> {
        let (from, to) = (cstr(from)?, cstr(to)?);
        #[allow(unsafe_code)]
        // SAFETY: valid descriptor and NUL-terminated single names;
        // `renameat` never follows a link at either name.
        let done = unsafe {
            libc::renameat(
                dir.fd.as_raw_fd(),
                from.as_ptr(),
                dir.fd.as_raw_fd(),
                to.as_ptr(),
            )
        };
        if done == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    pub(super) fn remove_file(dir: &SpaceDir, name: &Path) -> io::Result<()> {
        let name = cstr(name)?;
        #[allow(unsafe_code)]
        // SAFETY: valid descriptor and NUL-terminated single name.
        if unsafe { libc::unlinkat(dir.fd.as_raw_fd(), name.as_ptr(), 0) } == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    pub(super) fn open_file(parent: &SpaceDir, name: &Path) -> io::Result<File> {
        let fd = open_beneath(parent.fd.as_raw_fd(), name, libc::O_RDONLY, 0)?;
        let meta = stat(fd.as_raw_fd())?;
        if meta.st_mode & libc::S_IFMT != libc::S_IFREG {
            return Err(escape(&parent.path.join(name)));
        }
        Ok(File::from(fd))
    }

    pub(super) fn kind(parent: &SpaceDir, name: &Path) -> io::Result<Option<EntryKind>> {
        let c_name = cstr(name)?;
        #[allow(unsafe_code)]
        // SAFETY: `stat` is plain data filled by the kernel.
        let mut out: libc::stat = unsafe { std::mem::zeroed() };
        #[allow(unsafe_code)]
        // SAFETY: valid descriptor, NUL-terminated name, valid buffer;
        // AT_SYMLINK_NOFOLLOW reports a link as a link.
        let done = unsafe {
            libc::fstatat(
                parent.fd.as_raw_fd(),
                c_name.as_ptr(),
                &mut out,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        if done != 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::NotFound {
                return Ok(None);
            }
            return Err(error);
        }
        Ok(Some(match out.st_mode & libc::S_IFMT {
            libc::S_IFREG => EntryKind::File,
            libc::S_IFDIR => EntryKind::Dir,
            _ => EntryKind::Other,
        }))
    }

    pub(super) fn entries(dir: &SpaceDir) -> io::Result<Vec<(OsString, EntryKind)>> {
        // The descriptor's own /proc entry names exactly the opened
        // directory; entry types come from the listing, never a follow.
        let listing = std::fs::read_dir(format!("/proc/self/fd/{}", dir.fd.as_raw_fd()))?;
        let mut out = Vec::new();
        for entry in listing {
            let entry = entry?;
            let kind = entry.file_type()?;
            let kind = if kind.is_file() {
                EntryKind::File
            } else if kind.is_dir() {
                EntryKind::Dir
            } else {
                EntryKind::Other
            };
            out.push((entry.file_name(), kind));
        }
        Ok(out)
    }

    pub(super) fn connect_socket(
        dir: &SpaceDir,
        name: &Path,
    ) -> io::Result<std::os::unix::net::UnixStream> {
        let fd = open_beneath(dir.fd.as_raw_fd(), name, libc::O_PATH, 0)?;
        let meta = stat(fd.as_raw_fd())?;
        if meta.st_mode & libc::S_IFMT != libc::S_IFSOCK {
            return Err(escape(&dir.path.join(name)));
        }
        // Connecting through the descriptor's /proc entry reaches exactly
        // the socket inode opened above; no path is walked again.
        std::os::unix::net::UnixStream::connect(format!("/proc/self/fd/{}", fd.as_raw_fd()))
    }
}

#[cfg(not(target_os = "linux"))]
mod imp {
    use super::{EntryKind, SpaceDir, escape};
    use std::ffi::OsString;
    use std::fs::File;
    use std::io;
    use std::path::Path;

    /// A link, or on Windows any reparse point (junctions included).
    fn redirects(meta: &std::fs::Metadata) -> bool {
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt as _;
            const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
            if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return true;
            }
        }
        meta.file_type().is_symlink()
    }

    fn check(path: &Path) -> io::Result<std::fs::Metadata> {
        let meta = std::fs::symlink_metadata(path)?;
        if redirects(&meta) {
            return Err(escape(path));
        }
        Ok(meta)
    }

    pub(super) fn open_root(root: &Path) -> io::Result<SpaceDir> {
        let meta = check(root)?;
        if !meta.is_dir() {
            return Err(escape(root));
        }
        Ok(SpaceDir {
            path: root.to_path_buf(),
        })
    }

    pub(super) fn mkdir(parent: &SpaceDir, name: &Path) -> io::Result<()> {
        check(&parent.path)?;
        match std::fs::create_dir(parent.path.join(name)) {
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => Err(error),
            _ => Ok(()),
        }
    }

    pub(super) fn open_dir(parent: &SpaceDir, name: &Path) -> io::Result<SpaceDir> {
        open_root(&parent.path.join(name))
    }

    pub(super) fn create_new(parent: &SpaceDir, name: &Path, _mode: u32) -> io::Result<File> {
        check(&parent.path)?;
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(parent.path.join(name))
    }

    pub(super) fn rename(dir: &SpaceDir, from: &Path, to: &Path) -> io::Result<()> {
        check(&dir.path)?;
        let target = dir.path.join(to);
        if std::fs::symlink_metadata(&target).is_ok_and(|meta| redirects(&meta)) {
            std::fs::remove_file(&target)?;
        }
        std::fs::rename(dir.path.join(from), target)
    }

    pub(super) fn remove_file(dir: &SpaceDir, name: &Path) -> io::Result<()> {
        std::fs::remove_file(dir.path.join(name))
    }

    pub(super) fn open_file(parent: &SpaceDir, name: &Path) -> io::Result<File> {
        let path = parent.path.join(name);
        let meta = check(&path)?;
        if !meta.is_file() {
            return Err(escape(&path));
        }
        File::open(path)
    }

    pub(super) fn kind(parent: &SpaceDir, name: &Path) -> io::Result<Option<EntryKind>> {
        match std::fs::symlink_metadata(parent.path.join(name)) {
            Ok(meta) if redirects(&meta) => Ok(Some(EntryKind::Other)),
            Ok(meta) if meta.is_file() => Ok(Some(EntryKind::File)),
            Ok(meta) if meta.is_dir() => Ok(Some(EntryKind::Dir)),
            Ok(_) => Ok(Some(EntryKind::Other)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub(super) fn entries(dir: &SpaceDir) -> io::Result<Vec<(OsString, EntryKind)>> {
        check(&dir.path)?;
        let mut out = Vec::new();
        for entry in std::fs::read_dir(&dir.path)? {
            let entry = entry?;
            let meta = std::fs::symlink_metadata(entry.path())?;
            let kind = if redirects(&meta) {
                EntryKind::Other
            } else if meta.is_file() {
                EntryKind::File
            } else if meta.is_dir() {
                EntryKind::Dir
            } else {
                EntryKind::Other
            };
            out.push((entry.file_name(), kind));
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "wefton-space-fs-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or_default()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn unit_plain_relative_refuses_escapes() {
        assert!(plain_relative(Path::new("web/a.txt")).is_ok());
        for bad in ["", "..", "../x", "a/../b", "/etc/passwd", "./a"] {
            assert!(plain_relative(Path::new(bad)).is_err(), "{bad}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn unit_links_are_never_followed() {
        let base = scratch("links");
        let root = base.join("space");
        let outside = base.join("outside");
        std::fs::create_dir_all(root.join("real")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret"), b"host").unwrap();
        std::os::unix::fs::symlink(&outside, root.join("web")).unwrap();
        std::os::unix::fs::symlink(outside.join("secret"), root.join("real/file")).unwrap();
        std::os::unix::fs::symlink(base.join("nowhere"), root.join("real/dangling")).unwrap();
        let space = SpaceDir::open_root(&root).unwrap();
        // A linked directory: no create, no open, nothing appears outside.
        assert!(space.dir(Path::new("web"), true).is_err());
        assert!(space.create_new(Path::new("web/out.txt"), 0o600).is_err());
        // A linked file and a dangling link: refused, never followed.
        assert!(space.open_file(Path::new("real/file")).is_err());
        assert!(space.create_new(Path::new("real/dangling"), 0o600).is_err());
        assert!(!base.join("nowhere").exists());
        assert_eq!(
            std::fs::read_dir(&outside).unwrap().count(),
            1,
            "nothing was written outside"
        );
        assert_eq!(
            space.kind(Path::new("real/dangling")).unwrap(),
            Some(EntryKind::Other)
        );
        // A plain path works.
        let made = space.dir(Path::new("shots"), true).unwrap();
        use std::io::Write as _;
        made.create_new(Path::new("a.jpg"), 0o600)
            .unwrap()
            .write_all(b"x")
            .unwrap();
        assert_eq!(std::fs::read(root.join("shots/a.jpg")).unwrap(), b"x");
        // The root itself must not be a link.
        std::os::unix::fs::symlink(&root, base.join("root-link")).unwrap();
        assert!(SpaceDir::open_root(&base.join("root-link")).is_err());
        let _ = std::fs::remove_dir_all(&base);
    }
}

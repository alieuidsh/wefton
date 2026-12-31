//! Descriptor-relative filesystem operations for Linux retention.
use rustix::fs::{self, AtFlags, FileType, Mode, OFlags, RenameFlags, ResolveFlags, Stat};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::AsFd;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_NAME: AtomicU64 = AtomicU64::new(0);
const DIR: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC);
const BENEATH: ResolveFlags = ResolveFlags::BENEATH
    .union(ResolveFlags::NO_SYMLINKS)
    .union(ResolveFlags::NO_MAGICLINKS)
    .union(ResolveFlags::NO_XDEV);

pub struct RetentionDir {
    file: File,
    stat: Stat,
}

impl RetentionDir {
    pub fn open(path: &Path) -> io::Result<Self> {
        Self::from_file(File::from(fs::open(
            path,
            DIR | OFlags::NOFOLLOW,
            Mode::empty(),
        )?))
    }

    pub fn from_file(file: File) -> io::Result<Self> {
        let stat = fs::fstat(&file)?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::Directory {
            return Err(io::ErrorKind::NotADirectory.into());
        }
        Ok(Self { file, stat })
    }

    pub fn file(&self) -> &File {
        &self.file
    }

    pub fn into_file(self) -> File {
        self.file
    }

    /// Return a directory pinned to the same filesystem as its parent.
    pub fn dir(&self, relative: &str) -> io::Result<Self> {
        let mut held = None;
        for name in relative.split('/') {
            let parent = held.as_ref().unwrap_or(self);
            let file = parent
                .open_entry(name, DIR, Mode::empty())
                .map_err(|error| parent.stat(name).err().unwrap_or(error))?;
            let child = Self::from_file(file)?;
            if child.stat.st_uid != self.stat.st_uid {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            held = Some(child);
        }
        held.ok_or_else(|| io::ErrorKind::InvalidInput.into())
    }

    fn open_entry(&self, name: &str, flags: OFlags, mode: Mode) -> io::Result<File> {
        let name = component(name)?;
        let flags = flags | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let fd = match fs::openat2(&self.file, name, flags, mode, BENEATH) {
            Err(rustix::io::Errno::NOSYS) => fs::openat(&self.file, name, flags, mode),
            result => result,
        }
        .map_err(|error| named_error(name, error))?;
        let file = File::from(fd);
        if fs::fstat(&file)?.st_dev != self.stat.st_dev {
            return Err(named_error(name, rustix::io::Errno::XDEV));
        }
        Ok(file)
    }

    pub fn stat(&self, name: &str) -> io::Result<Stat> {
        let name = component(name)?;
        let stat = fs::statat(&self.file, name, AtFlags::SYMLINK_NOFOLLOW)
            .map_err(|error| named_error(name, error))?;
        if FileType::from_raw_mode(stat.st_mode) == FileType::Symlink {
            return Err(named_error(name, rustix::io::Errno::LOOP));
        }
        Ok(stat)
    }

    pub fn regular(&self, name: &str) -> io::Result<File> {
        if FileType::from_raw_mode(self.stat(name)?.st_mode) != FileType::RegularFile {
            return Err(named_error(name, rustix::io::Errno::PERM));
        }
        let file = self.open_entry(name, OFlags::RDONLY | OFlags::NONBLOCK, Mode::empty())?;
        self.check_regular(name, &file)?;
        Ok(file)
    }

    fn check_regular(&self, name: &str, file: &File) -> io::Result<()> {
        let stat = fs::fstat(file)?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile
            || stat.st_nlink != 1
            || stat.st_uid != self.stat.st_uid
        {
            return Err(named_error(name, rustix::io::Errno::PERM));
        }
        Ok(())
    }

    pub fn read(&self, name: &str) -> io::Result<Vec<u8>> {
        let mut data = Vec::new();
        self.regular(name)?.read_to_end(&mut data)?;
        Ok(data)
    }

    pub fn names(&self) -> io::Result<Vec<String>> {
        let mut names = Vec::new();
        for entry in fs::Dir::read_from(&self.file)? {
            let entry = entry?;
            if let Ok(name) = entry.file_name().to_str()
                && !matches!(name, "." | "..")
            {
                names.push(name.to_owned());
            }
        }
        Ok(names)
    }

    pub fn mkdir(&self, name: &str) -> io::Result<Self> {
        let name = component(name)?;
        match fs::mkdirat(&self.file, name, Mode::RWXU) {
            Ok(()) | Err(rustix::io::Errno::EXIST) => self.dir(name),
            Err(error) => Err(named_error(name, error)),
        }
    }

    /// Open an advisory lock without following links or accepting hard links.
    pub fn lock_file(&self, name: &str) -> io::Result<File> {
        let file = self.open_entry(
            name,
            OFlags::RDWR | OFlags::CREATE | OFlags::NONBLOCK,
            Mode::RUSR | Mode::WUSR,
        )?;
        self.check_regular(name, &file)?;
        Ok(file)
    }

    pub fn sync(&self) -> io::Result<()> {
        self.file.sync_all()
    }

    pub fn replace(&self, name: &str, bytes: &[u8]) -> io::Result<()> {
        let name = component(name)?;
        match self.regular(name) {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let tmp = temporary_name();
        let mut file = self.open_entry(
            &tmp,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL,
            Mode::RUSR | Mode::WUSR,
        )?;
        let result = (|| {
            file.write_all(bytes)?;
            file.sync_all()?;
            fs::renameat(&self.file, &tmp, &self.file, name)?;
            self.sync()
        })();
        if result.is_err() {
            let _ = self.remove(&tmp, &fs::fstat(&file)?);
        }
        result
    }

    pub fn remove(&self, name: &str, expected: &Stat) -> io::Result<()> {
        remove_identified(&self.file, name, expected)
    }

    /// A caller with a durable pending-removal record can recover this
    /// deterministic quarantine name after an interruption.
    pub fn remove_recoverable(&self, name: &str, expected: &Stat) -> io::Result<()> {
        remove_with(&self.file, name, expected, &quarantine_name(name), || {})
    }

    /// Put an interrupted quarantine back under its original name so the
    /// caller can retry removal. Refuse to replace a new occupant.
    pub fn restore_quarantined(&self, name: &str) -> io::Result<()> {
        let name = component(name)?;
        let staged = quarantine_name(name);
        let file = match self.regular(&staged) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        let expected = fs::fstat(&file)?;
        fs::renameat_with(
            &self.file,
            &staged,
            &self.file,
            name,
            RenameFlags::NOREPLACE,
        )?;
        let restored = self.stat(name)?;
        if (restored.st_dev, restored.st_ino) != (expected.st_dev, expected.st_ino) {
            fs::renameat_with(
                &self.file,
                name,
                &self.file,
                &staged,
                RenameFlags::NOREPLACE,
            )?;
            return Err(named_error(name, rustix::io::Errno::STALE));
        }
        Ok(())
    }
}

/// The entry is moved to an unused name and checked there. If either the
/// identity changed or removal fails, restore it without overwriting an
/// entry that arrived under its original name in the meantime.
pub fn remove_identified(parent: impl AsFd, name: &str, expected: &Stat) -> io::Result<()> {
    remove_with(parent, name, expected, &temporary_name(), || {})
}

fn remove_with(
    parent: impl AsFd,
    name: &str,
    expected: &Stat,
    tmp: &str,
    before_rename: impl FnOnce(),
) -> io::Result<()> {
    let parent = parent.as_fd();
    let name = component(name)?;
    let matches = |candidate| {
        fs::statat(parent, candidate, AtFlags::SYMLINK_NOFOLLOW).is_ok_and(|stat| {
            stat.st_dev == expected.st_dev
                && stat.st_ino == expected.st_ino
                && stat.st_mode & libc::S_IFMT == expected.st_mode & libc::S_IFMT
        })
    };
    if !matches(name) {
        return Err(named_error(name, rustix::io::Errno::STALE));
    }
    before_rename();
    fs::renameat_with(parent, name, parent, tmp, RenameFlags::NOREPLACE)?;
    let result = if matches(tmp) {
        let flags = if FileType::from_raw_mode(expected.st_mode) == FileType::Directory {
            AtFlags::REMOVEDIR
        } else {
            AtFlags::empty()
        };
        fs::unlinkat(parent, tmp, flags)
    } else {
        Err(rustix::io::Errno::STALE)
    };
    if let Err(error) = result {
        fs::renameat_with(parent, tmp, parent, name, RenameFlags::NOREPLACE).map_err(
            |restore| io::Error::other(format!("cannot restore {name} from {tmp}: {restore}")),
        )?;
        return Err(named_error(name, error));
    }
    Ok(())
}

pub fn quarantine_name(name: &str) -> String {
    format!(".retention-remove-{name}")
}

fn component(name: &str) -> io::Result<&str> {
    if matches!(name, "" | "." | "..") || name.contains(['/', '\0']) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(name)
}

fn temporary_name() -> String {
    let sequence = NEXT_NAME.fetch_add(1, Ordering::Relaxed);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!(".retention-{now:x}-{sequence:x}")
}

fn named_error(name: &str, error: rustix::io::Errno) -> io::Error {
    let kind = io::Error::from(error).kind();
    if error == rustix::io::Errno::LOOP {
        return io::Error::new(kind, format!("{name} is a symlink"));
    }
    io::Error::new(kind, format!("{name}: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn soak_retention_restores_an_entry_swapped_after_the_first_check() {
        struct Scratch(std::path::PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        let path = Scratch(std::env::temp_dir().join(temporary_name()));
        std::fs::create_dir(&path.0).unwrap();
        for (name, bytes) in [("candidate", b"old"), ("arrival", b"new")] {
            std::fs::write(path.0.join(name), bytes).unwrap();
        }
        let dir = RetentionDir::open(&path.0).unwrap();
        let file = dir.regular("candidate").unwrap();
        let expected = fs::fstat(&file).unwrap();
        let error = remove_with(
            dir.file(),
            "candidate",
            &expected,
            &temporary_name(),
            || {
                fs::renameat(dir.file(), "candidate", dir.file(), "saved").unwrap();
                fs::renameat(dir.file(), "arrival", dir.file(), "candidate").unwrap();
            },
        )
        .unwrap_err();
        assert_eq!(
            error.kind(),
            io::Error::from(rustix::io::Errno::STALE).kind()
        );
        assert_eq!(dir.read("candidate").unwrap(), b"new");
        assert_eq!(dir.read("saved").unwrap(), b"old");
        assert_eq!(dir.names().unwrap().len(), 2);
    }
}

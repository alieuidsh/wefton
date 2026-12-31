//! Unix half of the mod store's folder walk: `openat` with `O_NOFOLLOW`.

use std::fs::File;
use std::io;
use std::path::Path;

use rustix::fs::{
    AtFlags, CWD, Dir, FileType, Mode, OFlags, fchmod, mkdirat, openat, renameat, statat, unlinkat,
};

use super::Fault;

const FOLDER: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC);

/// What stands at `name`, without following it.
fn kind(parent: &File, name: &str) -> Result<FileType, Fault> {
    let stat =
        statat(parent, name, AtFlags::SYMLINK_NOFOLLOW).map_err(|error| match io::Error::from(
            error,
        )
        .kind()
        {
            io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => Fault::Missing,
            _ => Fault::Io,
        })?;
    Ok(FileType::from_raw_mode(stat.st_mode))
}

pub(super) fn open_root(path: &Path, follow: bool) -> Result<File, Fault> {
    let flags = if follow {
        FOLDER
    } else {
        FOLDER | OFlags::NOFOLLOW
    };
    match openat(CWD, path, flags, Mode::empty()) {
        Ok(fd) => Ok(File::from(fd)),
        Err(error) => match std::fs::symlink_metadata(path) {
            Ok(meta) if meta.file_type().is_symlink() && !follow => Err(Fault::Link),
            Ok(meta) if !meta.is_dir() => Err(Fault::Other),
            _ => Err(io::Error::from(error).into()),
        },
    }
}

pub(super) fn open_folder(parent: &File, name: &str) -> Result<File, Fault> {
    match kind(parent, name)? {
        FileType::Directory => openat(parent, name, FOLDER | OFlags::NOFOLLOW, Mode::empty())
            .map(File::from)
            .map_err(|error| io::Error::from(error).into()),
        FileType::Symlink => Err(Fault::Link),
        _ => Err(Fault::Missing),
    }
}

pub(super) fn open_file(parent: &File, name: &str) -> Result<File, Fault> {
    match kind(parent, name)? {
        FileType::RegularFile => {}
        FileType::Symlink => return Err(Fault::Link),
        _ => return Err(Fault::Other),
    }
    // Non-blocking, so a pipe swapped in after the look cannot stall the open;
    // the kind is checked again on the open file itself.
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = openat(parent, name, flags, Mode::empty())
        .map(File::from)
        .map_err(|error| Fault::from(io::Error::from(error)))?;
    if !file.metadata()?.file_type().is_file() {
        return Err(Fault::Other);
    }
    Ok(file)
}

pub(super) fn create_folder(parent: &File, name: &str) -> io::Result<()> {
    mkdirat(parent, name, Mode::RWXU)?;
    Ok(())
}

pub(super) fn create_file(parent: &File, name: &str) -> io::Result<File> {
    let mode = Mode::RUSR | Mode::WUSR;
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let fd = openat(parent, name, flags, mode)?;
    // A strict umask may have taken the owner's own bits; this never widens.
    fchmod(&fd, mode)?;
    Ok(File::from(fd))
}

pub(super) fn names(folder: &File, _path: &Path) -> io::Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in Dir::read_from(folder)? {
        let entry = entry?;
        if let Ok(name) = entry.file_name().to_str()
            && name != "."
            && name != ".."
        {
            names.push(name.to_owned());
        }
    }
    Ok(names)
}

pub(super) fn rename(folder: &File, _path: &Path, from: &str, to: &str) -> io::Result<()> {
    renameat(folder, from, folder, to)?;
    Ok(())
}

pub(super) fn remove(folder: &File, path: &Path, name: &str) -> io::Result<()> {
    let stat = statat(folder, name, AtFlags::SYMLINK_NOFOLLOW)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::Directory {
        unlinkat(folder, name, AtFlags::empty())?;
        return Ok(());
    }
    let below = File::from(openat(
        folder,
        name,
        FOLDER | OFlags::NOFOLLOW,
        Mode::empty(),
    )?);
    let path = path.join(name);
    for entry in names(&below, &path)? {
        remove(&below, &path, &entry)?;
    }
    unlinkat(folder, name, AtFlags::REMOVEDIR)?;
    Ok(())
}

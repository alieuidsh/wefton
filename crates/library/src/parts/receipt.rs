//! A part is installed when this program has seen its bytes and they are the
//! pinned ones. The receipt beside a file keeps which file that was (device,
//! inode, size, and both times to the nanosecond; the change time cannot be
//! set back). While the file is still that one it is not read again.
//! The check guards against damage, a cut download and another version, not
//! against a program that can already write into the user's 0700 parts folder.

use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};

/// What a look at one installed file found.
#[derive(Debug)]
pub enum Checked {
    /// The pinned bytes, held open: the very file that was looked at.
    Good(File),
    Missing,
    /// Other bytes. The file has been moved to `<name>.damaged`.
    Damaged,
}

fn beside(path: &Path, end: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(end);
    name.into()
}

#[cfg_attr(windows, allow(unsafe_code))]
pub(crate) fn identity(file: &File) -> io::Result<String> {
    let meta = file.metadata()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        Ok(format!(
            "{} {} {} {}.{:09} {}.{:09}",
            meta.dev(),
            meta.ino(),
            meta.len(),
            meta.mtime(),
            meta.mtime_nsec(),
            meta.ctime(),
            meta.ctime_nsec()
        ))
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, FILE_BASIC_INFO, FileBasicInfo, GetFileInformationByHandle,
            GetFileInformationByHandleEx,
        };
        let handle = HANDLE(file.as_raw_handle());
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        let mut basic = FILE_BASIC_INFO::default();
        // SAFETY: the file remains open and both output values are valid.
        unsafe {
            GetFileInformationByHandle(handle, &mut info).map_err(io::Error::other)?;
            GetFileInformationByHandleEx(
                handle,
                FileBasicInfo,
                std::ptr::addr_of_mut!(basic).cast(),
                std::mem::size_of::<FILE_BASIC_INFO>() as u32,
            )
            .map_err(io::Error::other)?;
        }
        Ok(format!(
            "win1 {} {} {} {} {} {}",
            info.dwVolumeSerialNumber,
            info.nFileIndexHigh,
            info.nFileIndexLow,
            meta.len(),
            basic.LastWriteTime,
            basic.ChangeTime
        ))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let written = meta
            .modified()?
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        Ok(format!("{} {}", meta.len(), written.as_nanos()))
    }
}

fn digest(mut file: &File) -> io::Result<String> {
    let mut hasher = Sha256::new();
    let mut block = vec![0_u8; 1 << 16];
    loop {
        match file.read(&mut block)? {
            0 => break,
            n => hasher.update(&block[..n]),
        }
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// A receipt that cannot be written only means the next look reads again.
fn write(path: &Path, sha256: &str, identity: &str) {
    let _ = wefton_foundation::durable::replace(
        &beside(path, ".receipt"),
        format!("{sha256} {identity}").as_bytes(),
    );
}

/// The file has the pinned bytes and did not change while they were read.
fn holds(file: &File, seen: &str, bytes: u64, sha256: &str) -> io::Result<bool> {
    let pinned = file.metadata()?.len() == bytes && digest(file)? == sha256;
    if identity(file)? != seen {
        return Err(io::Error::other("the file changed while it was read"));
    }
    Ok(pinned)
}

/// What a write changes and giving a file its name does not.
fn contents(file: &File) -> io::Result<(u64, Option<std::time::SystemTime>)> {
    let meta = file.metadata()?;
    Ok((meta.len(), meta.modified().ok()))
}

/// Whether two names are the same file.
fn same_file(a: &File, b: &File) -> bool {
    #[cfg(windows)]
    {
        identity(a)
            .ok()
            .zip(identity(b).ok())
            .is_some_and(|(a, b)| a == b)
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        a.metadata()
            .ok()
            .zip(b.metadata().ok())
            .is_some_and(|(a, b)| a.dev() == b.dev() && a.ino() == b.ino())
    }
    #[cfg(not(any(unix, windows)))]
    {
        false
    }
}

/// Puts a download in its place. The receipt is taken from the very handle
/// whose bytes were hashed, before the file has its name, and is compared after.
pub fn place(staged: &Path, path: &Path, bytes: u64, sha256: &str) -> io::Result<()> {
    let file = File::open(staged)?;
    let seen = identity(&file)?;
    let written = contents(&file)?;
    if !holds(&file, &seen, bytes, sha256)? {
        return Err(io::Error::other("the download is not the pinned file"));
    }
    std::fs::rename(staged, path)?;
    let placed = identity(&file)?;
    if contents(&file)? != written || !same_file(&file, &File::open(path)?) {
        return Err(io::Error::other(
            "the file changed while it was put in place",
        ));
    }
    write(path, sha256, &placed);
    Ok(())
}

/// Whether the file at this name is still the one that was checked.
pub(crate) fn still_same(path: &Path, seen: &str) -> bool {
    File::open(path)
        .and_then(|file| identity(&file))
        .is_ok_and(|now| now == seen)
}

pub fn check(path: &Path, bytes: u64, sha256: &str) -> io::Result<Checked> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Checked::Missing),
        Err(error) => return Err(error),
    };
    // Taken before the bytes are read: a write during the reading shows next time.
    let seen = identity(&file)?;
    let receipt = beside(path, ".receipt");
    if file.metadata()?.len() == bytes
        && std::fs::read_to_string(&receipt).is_ok_and(|kept| kept == format!("{sha256} {seen}"))
    {
        return Ok(Checked::Good(file));
    }
    if holds(&file, &seen, bytes, sha256)? {
        write(path, sha256, &seen);
        return Ok(Checked::Good(file));
    }
    let _ = std::fs::remove_file(receipt);
    std::fs::rename(path, beside(path, ".damaged"))?;
    Ok(Checked::Damaged)
}

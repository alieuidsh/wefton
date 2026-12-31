//! The SHA-256 of a program file. A file is read in full once; the result is
//! kept under its device, inode, size, modification time and change time, in
//! this process and in the data folder, and the file is read again only when
//! one of them changed. The caller still compares the digest with its pin every
//! time.

use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

/// Why no digest was produced.
#[derive(Debug, PartialEq, Eq)]
pub enum DigestStop {
    Unreadable,
    Stopped,
}

/// Smaller files are read every time.
pub const KEEP_FROM_BYTES: u64 = 1024 * 1024;
/// A file changed more recently than this is not remembered: a second write
/// within the file system's time step would leave the same stamp.
const SETTLED_SECONDS: i64 = 2;
const MAX_KEPT: usize = 256;

static KEPT: Mutex<BTreeMap<Stamp, String>> = Mutex::new(BTreeMap::new());
static FOLDER: Mutex<Option<PathBuf>> = Mutex::new(None);
static READ_BYTES: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Stamp {
    device: u64,
    inode: u64,
    size: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

#[cfg(unix)]
fn stamp(file: &File) -> Option<Stamp> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata().ok()?;
    meta.is_file().then(|| Stamp {
        device: meta.dev(),
        inode: meta.ino(),
        size: meta.size(),
        modified: (meta.mtime(), meta.mtime_nsec()),
        changed: (meta.ctime(), meta.ctime_nsec()),
    })
}

/// No change time the owner cannot set: every call reads the file.
#[cfg(not(unix))]
fn stamp(_: &File) -> Option<Stamp> {
    None
}

fn settled(stamp: &Stamp) -> bool {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|now| i64::try_from(now.as_secs()).ok())
        .is_some_and(|now| now.saturating_sub(stamp.changed.0) >= SETTLED_SECONDS)
}

/// Keep digests in `data_dir` too, so that the next process does not read the
/// files again. Only the owner of the data folder can write there.
pub fn persist_in(data_dir: &Path) {
    if let Ok(mut folder) = FOLDER.lock() {
        *folder = Some(data_dir.join("runtimes").join("digests"));
    }
}

/// Bytes this process has read to compute digests.
pub fn bytes_read() -> u64 {
    READ_BYTES.load(Ordering::Relaxed)
}

fn record(stamp: &Stamp) -> String {
    format!(
        "v1 {} {} {} {} {} {} {}",
        stamp.device,
        stamp.inode,
        stamp.size,
        stamp.modified.0,
        stamp.modified.1,
        stamp.changed.0,
        stamp.changed.1
    )
}

fn record_path(stamp: &Stamp) -> Option<PathBuf> {
    let folder = FOLDER.lock().ok()?.clone()?;
    Some(folder.join(format!("{}-{}", stamp.device, stamp.inode)))
}

fn recall(stamp: &Stamp) -> Option<String> {
    if let Some(digest) = KEPT.lock().ok()?.get(stamp) {
        return Some(digest.clone());
    }
    let text = std::fs::read_to_string(record_path(stamp)?).ok()?;
    let digest = text.strip_prefix(&record(stamp))?.trim();
    (digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then(|| digest.to_owned())
}

#[cfg(unix)]
fn owner_only(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn owner_only(_: &Path) {}

/// A digest that cannot be saved is only computed again next time.
fn remember(stamp: Stamp, digest: &str) {
    if let Ok(mut kept) = KEPT.lock() {
        if kept.len() >= MAX_KEPT {
            kept.clear();
        }
        kept.insert(stamp, digest.to_owned());
    }
    let Some(path) = record_path(&stamp) else {
        return;
    };
    let Some(folder) = path.parent() else {
        return;
    };
    // The data folder itself must already exist.
    if !folder.parent().is_some_and(Path::is_dir) || std::fs::create_dir_all(folder).is_err() {
        return;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700));
    }
    if std::fs::read_dir(folder).is_ok_and(|entries| entries.count() >= MAX_KEPT) {
        let _ = std::fs::remove_dir_all(folder);
        let _ = std::fs::create_dir_all(folder);
    }
    let partial = path.with_extension(format!("{}.new", std::process::id()));
    if std::fs::write(&partial, format!("{} {digest}\n", record(&stamp))).is_ok() {
        owner_only(&partial);
        let _ = std::fs::rename(&partial, &path);
    }
}

/// The digest of the whole open file. `stop` is asked between reads with the
/// number of bytes read so far; answering true gives up.
pub fn sha256_of(file: &File, stop: &mut dyn FnMut(u64) -> bool) -> Result<String, DigestStop> {
    let before = stamp(file).filter(|stamp| stamp.size >= KEEP_FROM_BYTES);
    if let Some(digest) = before.as_ref().and_then(recall) {
        return Ok(digest);
    }
    let mut handle = file;
    handle
        .seek(SeekFrom::Start(0))
        .map_err(|_| DigestStop::Unreadable)?;
    let mut digest = Sha256::new();
    let mut buffer = vec![0u8; 256 * 1024];
    let mut read_so_far = 0u64;
    loop {
        let count = handle
            .read(&mut buffer)
            .map_err(|_| DigestStop::Unreadable)?;
        if count == 0 {
            break;
        }
        digest.update(&buffer[..count]);
        read_so_far += count as u64;
        READ_BYTES.fetch_add(count as u64, Ordering::Relaxed);
        if stop(read_so_far) {
            return Err(DigestStop::Stopped);
        }
    }
    let digest: String = digest
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if let Some(stamp) = before
        && self::stamp(file) == Some(stamp)
        && settled(&stamp)
    {
        remember(stamp, &digest);
    }
    Ok(digest)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn an_unchanged_file_is_read_once_and_a_changed_one_again() {
        // `FOLDER`, `KEPT` and `READ_BYTES` are process-wide: concurrent
        // digest readers would move this test's folder and byte counts.
        if !crate::self_executable::tests::alone(
            module_path!(),
            "an_unchanged_file_is_read_once_and_a_changed_one_again",
        ) {
            return;
        }
        let folder = std::env::temp_dir().join(format!("wefton-digest-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("runtimes")).unwrap();
        let path = folder.join("program");
        std::fs::write(&path, vec![7u8; 4 * 1024 * 1024]).unwrap();
        persist_in(&folder);
        std::thread::sleep(std::time::Duration::from_millis(2100));
        let digest = |path: &Path| sha256_of(&File::open(path).unwrap(), &mut |_| false).unwrap();
        let first = digest(&path);
        let after_first = bytes_read();
        assert_eq!(digest(&path), first);
        // A second process has nothing in memory, only the record.
        KEPT.lock().unwrap().clear();
        assert_eq!(digest(&path), first);
        assert!(bytes_read() - after_first < 1024 * 1024);

        let mut file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.write_all(b"changed").unwrap();
        drop(file);
        assert_ne!(digest(&path), first);
        std::fs::remove_dir_all(folder).unwrap();
    }
}

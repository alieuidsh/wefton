//! A file is either there with everything in it or not there: written beside its place,
//! synced, then given its name. A full disk or a stopped process leaves no empty or cut file.

use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

fn beside(path: &Path, bytes: &[u8]) -> io::Result<PathBuf> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    // Unused by any other writer: the moment and a count; `create_new` refuses a taken one.
    let temp = parent.join(format!(
        ".wefton-{}-{}.tmp",
        std::time::UNIX_EPOCH
            .elapsed()
            .map_or(0, |since| since.as_nanos()),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temp)?;
    if let Err(error) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        let _ = std::fs::remove_file(&temp);
        return Err(error);
    }
    Ok(temp)
}

fn sync_parent(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    if let Some(parent) = path.parent() {
        std::fs::File::open(parent)?.sync_all()?;
    }
    let _ = path;
    Ok(())
}

/// Makes `path` with `bytes`, readable by its owner only; `AlreadyExists` when it is there.
pub fn create(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let temp = beside(path, bytes)?;
    let named = std::fs::hard_link(&temp, path);
    let _ = std::fs::remove_file(&temp);
    named?;
    sync_parent(path)
}

/// Puts `bytes` at `path`, in place of what is there.
pub fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let temp = beside(path, bytes)?;
    if let Err(error) = std::fs::rename(&temp, path) {
        let _ = std::fs::remove_file(&temp);
        return Err(error);
    }
    sync_parent(path)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_file_appears_whole_and_never_takes_a_place_that_is_taken() {
        let moment = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("wefton-durable-{moment}"));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.json");
        super::create(&path, b"one").unwrap();
        let again = super::create(&path, b"two").unwrap_err();
        assert_eq!(again.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&path).unwrap(), b"one");
        super::replace(&path, b"three").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"three");
        assert_eq!(
            std::fs::read_dir(&dir).unwrap().count(),
            1,
            "nothing beside it"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

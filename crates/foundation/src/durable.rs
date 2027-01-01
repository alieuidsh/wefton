//! A file is either there with everything in it or not there: written beside its place,
//! synced, then given its name. A full disk or a stopped process leaves no empty or cut file.

use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

fn beside(path: &Path, bytes: &[u8]) -> io::Result<PathBuf> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let (temp, mut file) = open_temp(|| {
        parent.join(format!(
            ".wefton-{}-{}.tmp",
            std::time::UNIX_EPOCH
                .elapsed()
                .map_or(0, |since| since.as_nanos()),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ))
    })?;
    if let Err(error) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        let _ = std::fs::remove_file(&temp);
        return Err(error);
    }
    Ok(temp)
}

// Only a collision at the destination may tell create's callers it already exists.
fn open_temp(mut candidate: impl FnMut() -> PathBuf) -> io::Result<(PathBuf, std::fs::File)> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    for _ in 0..16 {
        let temp = candidate();
        match options.open(&temp) {
            Ok(file) => return Ok((temp, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::WouldBlock,
        "temporary names in use",
    ))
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
    fn a_taken_staging_name_does_not_mean_the_destination_exists() {
        let moment = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("wefton-stage-{moment}"));
        std::fs::create_dir(&dir).unwrap();
        let taken = dir.join("taken");
        let free = dir.join("free");
        std::fs::write(&taken, b"other").unwrap();
        let mut names = [taken.clone(), free.clone()].into_iter();
        let (path, _) = super::open_temp(|| names.next().unwrap()).unwrap();
        assert_eq!(path, free);
        let err = super::open_temp(|| taken.clone()).unwrap_err();
        assert_ne!(err.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&taken).unwrap(), b"other");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn temp_collision_never_reports_an_existing_destination() {
        let moment = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("wefton-collision-{moment}"));
        std::fs::create_dir(&dir).unwrap();
        let taken = dir.join("taken");
        let free = dir.join("free");
        std::fs::write(&taken, b"other writer").unwrap();
        let mut names = [taken.clone(), free.clone()].into_iter();
        let retried = super::open_temp(|| names.next().unwrap()).map(|(path, _)| path);
        let exhausted = super::open_temp(|| taken.clone()).unwrap_err();
        let original = std::fs::read(&taken).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
        assert_eq!(retried.unwrap(), free);
        assert_eq!(exhausted.kind(), std::io::ErrorKind::WouldBlock);
        assert_eq!(original, b"other writer");
    }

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

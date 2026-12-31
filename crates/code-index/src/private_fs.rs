//! Create index data with owner-only access even under a permissive umask.

use std::fs::{DirBuilder, File, OpenOptions};
use std::io;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::Path;

pub(crate) fn directory() -> DirBuilder {
    let mut options = DirBuilder::new();
    #[cfg(unix)]
    options.mode(0o700);
    options.recursive(true);
    options
}

/// Make `path` below the data folder, which must be there: a build that ends
/// after an uninstall never brings the folder back.
pub(crate) fn create_below(
    data_dir: &std::path::Path,
    path: &std::path::Path,
) -> std::io::Result<()> {
    let below = path
        .strip_prefix(data_dir)
        .map_err(|_| std::io::ErrorKind::InvalidInput)?;
    let mut at = data_dir.to_path_buf();
    for part in below.components() {
        at.push(part);
        match directory().recursive(false).create(&at) {
            Err(error) if error.kind() != std::io::ErrorKind::AlreadyExists => return Err(error),
            _ => {}
        }
    }
    Ok(())
}

fn writable() -> OpenOptions {
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    options.mode(0o600);
    options.write(true);
    options
}

pub(crate) fn create_file(path: &Path) -> io::Result<File> {
    writable().create_new(true).open(path)
}

pub(crate) fn open_lock(path: &Path) -> io::Result<File> {
    writable()
        .read(true)
        .create(true)
        .truncate(false)
        .open(path)
}

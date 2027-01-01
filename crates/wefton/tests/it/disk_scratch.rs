//! Private data for write-heavy CLI tests. Keep executable fixtures in
//! the usual temporary directory because /dev/shm may be mounted noexec.

use std::os::unix::fs::PermissionsExt;

pub(super) fn data_dir() -> tempfile::TempDir {
    let mut builder = tempfile::Builder::new();
    builder.permissions(std::fs::Permissions::from_mode(0o700));
    builder
        .tempdir_in("/dev/shm")
        .ok()
        .filter(|dir| {
            wefton_process::space_disk::disk_free_bytes(dir.path())
                .is_some_and(|bytes| bytes >= 64 << 20)
        })
        .unwrap_or_else(|| builder.tempdir().unwrap())
}

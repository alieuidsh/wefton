//! A temp dir that removes trees holding read-only runtime snapshots.
//!
//! The verified private copies under `<data>/runtimes/snapshots/<digest>/`
//! are read-only on purpose (0500 folders), so a plain [`tempfile::TempDir`]
//! cannot remove them when the test ends and leaks `.tmpXXXX` behind. The
//! guard below is the one shared helper every snapshot-making test uses,
//! in-process and out-of-process alike; the removal itself is the one all
//! test temp dirs share ([`crate::temp_dir::remove_test_tree`]).

use std::path::Path;

/// A temp dir for a data folder that may hold read-only snapshot copies.
///
/// This guard restores owner-write on the snapshot-tree directories on drop
/// — which also runs when the test fails or panics — before the temp dir
/// itself is removed.
pub struct SnapshotTempDir {
    dir: tempfile::TempDir,
}

impl SnapshotTempDir {
    /// The temp dir's path.
    pub fn path(&self) -> &Path {
        self.dir.path()
    }
}

impl Drop for SnapshotTempDir {
    fn drop(&mut self) {
        // The one removal for all test temp dirs: owner-write first (over
        // the whole tree, wherever the data folder sits below it), then the
        // removal, loud when anything stays.
        crate::temp_dir::remove_test_tree(self.dir.path());
    }
}

/// A temp dir that leaves nothing behind even when it holds read-only
/// snapshot copies.
pub fn snapshot_tempdir() -> SnapshotTempDir {
    SnapshotTempDir {
        dir: tempfile::tempdir().unwrap(),
    }
}

#[test]
fn snapshot_tempdir_removes_a_read_only_tree_on_drop_and_on_panic() {
    let path = {
        let dir = snapshot_tempdir();
        let path = dir.path().to_path_buf();
        plant_snapshot_tree(&path);
        path
    };
    assert!(!path.exists(), "a dropped guard leaves no temp dir");
    let (sent, received) = std::sync::mpsc::channel();
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let dir = snapshot_tempdir();
        sent.send(dir.path().to_path_buf()).unwrap();
        plant_snapshot_tree(dir.path());
        panic!("intentional: the guard must clean up on panic");
    }));
    assert!(panicked.is_err(), "the closure panicked");
    assert!(
        !received.recv().unwrap().exists(),
        "a panicking test leaves no temp dir"
    );
}

/// A read-only snapshot tree under `runtimes/snapshots/digest/`, as the
/// product leaves it: the copy folders are 0500, while `runtimes/` and
/// `snapshots/` stay writable. Returns the planted file.
#[cfg(test)]
fn plant_snapshot_tree(root: &Path) -> std::path::PathBuf {
    let nested = root
        .join("runtimes")
        .join("snapshots")
        .join("digest")
        .join("codex-resources");
    std::fs::create_dir_all(&nested).unwrap();
    let file = nested.join("bwrap");
    std::fs::write(&file, b"x").unwrap();
    // Read-only like a verified copy: 0400 files, 0500 folders, but only
    // inside the copy itself.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let readonly = |path: &Path, mode: u32| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        readonly(&file, 0o400);
        readonly(&nested, 0o500);
        readonly(nested.parent().unwrap(), 0o500);
    }
    #[cfg(not(unix))]
    {
        let readonly = |path: &Path| {
            let mut permissions = std::fs::symlink_metadata(path).unwrap().permissions();
            permissions.set_readonly(true);
            std::fs::set_permissions(path, permissions).unwrap();
        };
        readonly(&file);
        readonly(&nested);
        readonly(nested.parent().unwrap());
    }
    file
}

#[test]
fn snapshot_tempdir_removes_a_read_only_tree_below_a_data_folder() {
    // Out-of-process fixtures keep the data folder below the temp root
    // (`<tmp>/data/runtimes/snapshots/...`); that tree goes too.
    let path = {
        let dir = snapshot_tempdir();
        let path = dir.path().to_path_buf();
        let data = path.join("data");
        std::fs::create_dir(&data).unwrap();
        plant_snapshot_tree(&data);
        path
    };
    assert!(!path.exists(), "a data folder's snapshots leave nothing");
}

/// Files keep their modes: the guard only touches snapshot-tree
/// directories, so a file outside the snapshot tree and a hard link to a
/// snapshot file (the same inode, reachable elsewhere) are never chmodded.
#[cfg(unix)]
#[test]
fn snapshot_tempdir_leaves_outside_and_hardlinked_files_untouched() {
    use std::os::unix::fs::PermissionsExt as _;
    let outer = tempfile::tempdir().unwrap();
    let inner_link = outer.path().join("inner-link");
    let outside_link = outer.path().join("outside-link");
    {
        let dir = snapshot_tempdir();
        let inner = plant_snapshot_tree(dir.path());
        std::fs::hard_link(&inner, &inner_link).unwrap();
        let outside = dir.path().join("outside.txt");
        std::fs::write(&outside, b"outside").unwrap();
        std::fs::set_permissions(&outside, std::fs::Permissions::from_mode(0o440)).unwrap();
        std::fs::hard_link(&outside, &outside_link).unwrap();
    }
    let mode_of = |path: &Path| {
        std::fs::symlink_metadata(path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    };
    assert_eq!(
        mode_of(&inner_link),
        0o400,
        "a hard link to a snapshot file keeps its mode"
    );
    assert_eq!(
        mode_of(&outside_link),
        0o440,
        "a file outside the snapshot tree keeps its mode"
    );
}

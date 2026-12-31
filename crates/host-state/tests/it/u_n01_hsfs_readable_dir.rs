use std::path::{Path, PathBuf};
use wefton_host_state::fs_boundary::host_filesystem_adapter;
use wefton_state_ports::filesystem::FilesystemPort;

struct Fixture {
    path: PathBuf,
    _dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("create fixture");
        let path = dir.path().canonicalize().expect("canonical fixture");
        Self { path, _dir: dir }
    }
}

fn readable(root: &Path, path: &Path) -> bool {
    host_filesystem_adapter(root)
        .expect("adapter")
        .readable_dir(path)
        .expect("readable_dir")
}

#[test]
fn hsfs_readable_dir_true_for_dir() {
    let fx = Fixture::new();
    let empty = fx.path.join("empty");
    let full = fx.path.join("full");
    std::fs::create_dir(&empty).expect("empty dir");
    std::fs::create_dir(&full).expect("full dir");
    std::fs::write(full.join("a.txt"), b"a").expect("file");
    assert!(readable(&fx.path, &empty));
    assert!(readable(&fx.path, &full));
}

#[test]
fn hsfs_false_for_missing_and_file() {
    let fx = Fixture::new();
    let file = fx.path.join("plain.txt");
    std::fs::write(&file, b"x").expect("file");
    assert!(!readable(&fx.path, &fx.path.join("missing")));
    assert!(!readable(&fx.path, &file));
    assert!(!fx.path.join("missing").exists());
}

#[test]
fn hsfs_dot_is_data_root() {
    let fx = Fixture::new();
    assert!(readable(&fx.path, Path::new(".")));
    let missing_root = fx.path.join("no-root-yet");
    assert!(!readable(&missing_root, Path::new(".")));
    assert!(!missing_root.exists(), "a missing root is never created");
    let file_root = fx.path.join("root-file");
    std::fs::write(&file_root, b"x").expect("file");
    assert!(!readable(&file_root, Path::new(".")));
}

#[test]
fn hsfs_relative_non_dot_false() {
    let fx = Fixture::new();
    std::fs::create_dir(fx.path.join("sub")).expect("sub");
    assert!(!readable(&fx.path, Path::new("sub")));
    assert!(!readable(&fx.path, Path::new("./sub")));
    assert!(!readable(&fx.path, Path::new("..")));
    assert!(!readable(&fx.path, Path::new("")));
}

#[test]
fn hsfs_creates_nothing() {
    let fx = Fixture::new();
    let before: Vec<_> = std::fs::read_dir(&fx.path)
        .expect("list")
        .map(|e| e.expect("entry").file_name())
        .collect();
    assert!(!readable(&fx.path, &fx.path.join("a").join("b")));
    assert!(readable(&fx.path, Path::new(".")));
    let after: Vec<_> = std::fs::read_dir(&fx.path)
        .expect("list")
        .map(|e| e.expect("entry").file_name())
        .collect();
    assert_eq!(before, after);
}

#[cfg(unix)]
#[test]
fn hsfs_symlink_false() {
    let fx = Fixture::new();
    let real = fx.path.join("real");
    std::fs::create_dir(&real).expect("real");
    let link = fx.path.join("link");
    crate::link_fixture::fixture_link(
        &real,
        &link,
        wefton_host_state::fs_boundary::LinkKind::Directory,
    )
    .expect("symlink");
    let dangling = fx.path.join("dangling");
    crate::link_fixture::fixture_link(
        fx.path.join("nowhere"),
        &dangling,
        wefton_host_state::fs_boundary::LinkKind::Directory,
    )
    .expect("dangling");
    assert!(readable(&fx.path, &real));
    assert!(!readable(&fx.path, &link));
    assert!(!readable(&fx.path, &dangling));
}

#[cfg(unix)]
#[test]
fn hsfs_unreadable_dir_false() {
    use std::os::unix::fs::PermissionsExt;
    let fx = Fixture::new();
    let locked = fx.path.join("locked");
    std::fs::create_dir(&locked).expect("locked");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).expect("chmod");
    let still_listable = std::fs::read_dir(&locked).is_ok();
    let result = host_filesystem_adapter(&fx.path)
        .expect("adapter")
        .readable_dir(&locked);
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).expect("restore");
    if still_listable {
        eprintln!(
            "skip hsfs_unreadable_dir_false: running as root, chmod 000 does not hide entries"
        );
        return;
    }
    assert!(!result.expect("readable_dir"));
}

#[cfg(target_os = "linux")]
#[test]
fn hsfs_linux_open_does_not_follow_final_symlink() {
    use std::os::unix::fs::OpenOptionsExt;
    let fx = Fixture::new();
    let real = fx.path.join("real");
    std::fs::create_dir(&real).expect("real");
    std::fs::write(real.join("inside"), b"x").expect("inside");
    let link = fx.path.join("link");
    crate::link_fixture::fixture_link(
        &real,
        &link,
        wefton_host_state::fs_boundary::LinkKind::Directory,
    )
    .expect("symlink");
    let refused = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&link);
    assert!(refused.is_err(), "nofollow open must refuse a symlink");
    assert!(!readable(&fx.path, &link));
    assert!(!readable(&link, Path::new(".")));
    assert!(readable(&real, Path::new(".")));
}

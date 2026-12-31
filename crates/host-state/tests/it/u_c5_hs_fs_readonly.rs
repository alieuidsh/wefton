use std::path::{Path, PathBuf};
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_host_state::fs_boundary::acquire_filesystem_boundary;
use wefton_host_state::fs_identity::checked_path;
use wefton_state_ports::filesystem::{AcquisitionRequest, FilesystemBoundary, PinnedEntry};

struct Scratch(PathBuf);
impl Scratch {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("wefton-fsro-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create fixture");
        Self(path)
    }
    fn boundary(&self) -> Box<dyn FilesystemBoundary> {
        let request = AcquisitionRequest {
            registered_source: self.0.clone(),
            authorized_identity: checked_path(&self.0, false)
                .expect("root identity")
                .identity()
                .expect("root identity"),
        };
        acquire_filesystem_boundary(&request).expect("acquire fixture")
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn is_unsafe(error: &wefton_foundation::core_error::WeftonError) -> bool {
    error.code == ErrorCode::Forbidden
        && error.details.get("reason") == Some(&JsonValue::String("EUNSAFE".to_string()))
}

fn write_file(dir: &Scratch, name: &str, content: &[u8]) {
    let boundary = dir.boundary();
    boundary
        .create_file(Path::new(name), content, 0o600)
        .expect("create fixture file");
    boundary.close().expect("close fixture");
}

fn is_writable(path: &Path) -> bool {
    !std::fs::symlink_metadata(path)
        .expect("fixture meta")
        .permissions()
        .readonly()
}

#[test]
fn set_and_clear_read_only_file() {
    let dir = Scratch::new("file");
    write_file(&dir, "a.txt", b"data");
    let boundary = dir.boundary();
    boundary
        .set_read_only(Path::new("a.txt"), true)
        .expect("set readonly");
    boundary.close().expect("close");
    assert!(
        !is_writable(&dir.0.join("a.txt")),
        "file must lose write permission"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.0.join("a.txt"))
            .expect("meta")
            .permissions()
            .mode();
        assert_eq!(mode & 0o222, 0, "file mode must have no write bits");
        assert_ne!(mode & 0o444, 0, "file mode must stay readable");
    }
    let boundary = dir.boundary();
    boundary
        .set_read_only(Path::new("a.txt"), false)
        .expect("clear readonly");
    boundary.close().expect("close");
    assert!(
        is_writable(&dir.0.join("a.txt")),
        "file must be writable again"
    );
    assert_eq!(
        std::fs::read(dir.0.join("a.txt")).expect("read back"),
        b"data"
    );
}

#[test]
fn set_and_clear_read_only_directory() {
    let dir = Scratch::new("dir");
    let boundary = dir.boundary();
    boundary
        .create_directory(Path::new("sub"))
        .expect("create fixture dir");
    boundary.close().expect("close");
    let boundary = dir.boundary();
    boundary
        .set_read_only(Path::new("sub"), true)
        .expect("set readonly");
    boundary.close().expect("close");
    assert!(
        !is_writable(&dir.0.join("sub")),
        "directory must lose write permission"
    );
    let boundary = dir.boundary();
    boundary
        .set_read_only(Path::new("sub"), false)
        .expect("clear readonly");
    boundary.close().expect("close");
    assert!(
        is_writable(&dir.0.join("sub")),
        "directory must be writable again"
    );
}

#[test]
fn refuses_paths_outside_the_root() {
    let dir = Scratch::new("outside");
    write_file(&dir, "a.txt", b"data");
    let boundary = dir.boundary();
    assert!(
        matches!(
            boundary.set_read_only(Path::new("../escape"), true),
            Err(error) if is_unsafe(&error)
        ),
        "parent escape must be refused"
    );
    assert!(
        matches!(
            boundary.set_read_only(Path::new("/absolute"), true),
            Err(error) if is_unsafe(&error)
        ),
        "absolute path must be refused"
    );
    boundary.close().expect("close");
    assert!(
        is_writable(&dir.0.join("a.txt")),
        "refusals must not change anything"
    );
}

#[test]
#[cfg(unix)]
fn refuses_a_symlink_without_following_it() {
    let dir = Scratch::new("link");
    write_file(&dir, "target.txt", b"data");
    crate::link_fixture::fixture_link(
        "target.txt",
        dir.0.join("alias"),
        wefton_host_state::fs_boundary::LinkKind::File(
            wefton_host_state::fs_boundary::FileFallback::FailClosed,
        ),
    )
    .expect("plant link");
    let boundary = dir.boundary();
    assert!(
        boundary.set_read_only(Path::new("alias"), true).is_err(),
        "link itself must be refused"
    );
    boundary.close().expect("close");
    assert!(
        is_writable(&dir.0.join("target.txt")),
        "link target must stay writable"
    );
    assert_eq!(
        std::fs::read(dir.0.join("target.txt")).expect("read back"),
        b"data"
    );
}

#[test]
fn root_itself_can_be_flipped() {
    let dir = Scratch::new("root");
    let boundary = dir.boundary();
    boundary
        .set_read_only(Path::new(""), true)
        .expect("set readonly on root");
    boundary.close().expect("close");
    assert!(!is_writable(&dir.0), "root must lose write permission");
    let boundary = dir.boundary();
    boundary
        .set_read_only(Path::new(""), false)
        .expect("clear readonly on root");
    boundary.close().expect("close");
    assert!(is_writable(&dir.0), "root must be writable again");
}

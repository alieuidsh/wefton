use std::path::Path;
use wefton_foundation::core_error::ErrorCode;
use wefton_host_state::fs_boundary::{HostFilesystemAdapter, host_filesystem_adapter};
use wefton_state_ports::filesystem::FilesystemPort;

struct Scratch(std::path::PathBuf);
impl Scratch {
    fn new(name: &str) -> Self {
        let name = format!("wefton-disk-space-{}-{name}", std::process::id());
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir(&path).expect("create fixture root");
        Self(path)
    }

    fn adapter(&self) -> HostFilesystemAdapter {
        let root = self.0.canonicalize().expect("absolute fixture root");
        host_filesystem_adapter(&root).expect("bind fixture data root")
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir(&self.0);
    }
}

#[test]
fn existing_directory_has_space() {
    let root = Scratch::new("existing");
    let (total, free) = root
        .adapter()
        .disk_space(&std::env::temp_dir())
        .expect("disk space");
    assert!(total > 0);
    assert!(free <= total);
}

#[test]
fn file_has_parent_volume_total() {
    let root = Scratch::new("file");
    let file = std::env::current_exe().expect("test executable");
    let parent = file.parent().expect("parent");
    let total = root.adapter().disk_space(&file).expect("file disk space").0;
    let parent_total = root
        .adapter()
        .disk_space(parent)
        .expect("parent disk space")
        .0;
    assert_eq!(total, parent_total);
}

#[test]
fn missing_path_is_not_found() {
    let dir =
        std::env::temp_dir().join(format!("wefton-disk-space-missing-{}", std::process::id()));
    std::fs::create_dir(&dir).expect("create fixture");
    let root = dir.canonicalize().expect("absolute fixture root");
    let error = host_filesystem_adapter(&root)
        .expect("bind fixture data root")
        .disk_space(&dir.join("missing"))
        .expect_err("missing path");
    std::fs::remove_dir(&dir).expect("remove fixture");
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.message, "checked path could not be opened");
    assert_eq!(error.details.get("reason"), None);
}

#[test]
fn empty_path_is_invalid() {
    let root = Scratch::new("empty");
    let error = root
        .adapter()
        .disk_space(Path::new(""))
        .expect_err("empty path");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "invalid disk space path");
    assert_eq!(error.details.get("reason"), None);
}

#[test]
fn nul_path_is_invalid() {
    let root = Scratch::new("nul");
    let error = root
        .adapter()
        .disk_space(Path::new("a\0b"))
        .expect_err("NUL path");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "invalid disk space path");
    assert_eq!(error.details.get("reason"), None);
}

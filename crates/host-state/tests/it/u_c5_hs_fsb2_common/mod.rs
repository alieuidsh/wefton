use std::path::{Path, PathBuf};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_host_state::fs_boundary::acquire_filesystem_boundary;
use wefton_host_state::fs_identity::checked_path;
use wefton_state_ports::filesystem::{
    AcquisitionRequest, EntryIdentity, FilesystemBoundary, PinnedEntry,
};

pub(crate) struct Scratch(pub(crate) PathBuf);

impl Scratch {
    pub(crate) fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("wefton-fsb2-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create fixture");
        Self(path)
    }

    pub(crate) fn boundary(&self) -> Box<dyn FilesystemBoundary> {
        let identity = checked_path(&self.0, false)
            .unwrap_or_else(|_| panic!("root lease"))
            .identity()
            .expect("root identity");
        acquire_filesystem_boundary(&AcquisitionRequest {
            registered_source: self.0.clone(),
            authorized_identity: identity,
        })
        .unwrap_or_else(|_| panic!("boundary"))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(crate) fn listing(path: &Path) -> Vec<std::ffi::OsString> {
    let mut names: Vec<_> = std::fs::read_dir(path)
        .expect("list fixture")
        .map(|entry| entry.expect("fixture entry").file_name())
        .collect();
    names.sort();
    names
}

pub(crate) fn symlink_privilege_available() -> bool {
    #[cfg(not(windows))]
    {
        true
    }
    #[cfg(windows)]
    {
        static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *AVAILABLE.get_or_init(symlink_privilege_probe)
    }
}

#[cfg(windows)]
fn symlink_privilege_probe() -> bool {
    let base = std::env::temp_dir().join(format!("wefton-link-probe-{}", std::process::id()));
    std::fs::create_dir(&base).expect("create symlink probe directory");
    std::fs::write(base.join("target"), b"probe").expect("create symlink probe file");
    std::fs::create_dir(base.join("target-dir")).expect("create symlink probe target directory");
    let result = std::os::windows::fs::symlink_file("target", base.join("file-link"))
        .and_then(|()| std::os::windows::fs::symlink_dir("target-dir", base.join("dir-link")));
    std::fs::remove_dir_all(&base).expect("clean up symlink probe directory");
    match result {
        Ok(()) => true,
        Err(error) if error.raw_os_error() == Some(1314) => false,
        Err(error) => panic!("unexpected symlink probe failure: {error}"),
    }
}

pub(crate) fn assert_issued_rename(
    result: Result<(), WeftonError>,
    boundary: &dyn FilesystemBoundary,
    root: &Path,
    destination: &Path,
    expected: EntryIdentity,
) {
    #[cfg(target_os = "linux")]
    assert!(result == Ok(()), "issued destination rename must succeed");
    match result {
        Ok(()) => {
            assert!(
                boundary.stat(destination) == Ok(Some(expected)),
                "renamed entry identity changed"
            );
            assert!(
                boundary.stat(Path::new("source")) == Ok(None),
                "rename source remains"
            );
            assert!(
                std::fs::read(root.join(destination)).expect("read renamed file") == b"source",
                "renamed file content changed"
            );
            assert!(
                listing(root) == vec![destination.as_os_str().to_os_string()],
                "rename changed unexpected entries"
            );
        }
        Err(error) => {
            assert!(
                error.code == ErrorCode::Unsupported
                    && error.details.get("reason")
                        == Some(&JsonValue::String(
                            "no_replace_rename_unavailable".to_string()
                        )),
                "issued destination rename refused unexpectedly"
            );
            assert!(
                boundary.stat(destination) == Ok(None),
                "unsupported rename created a destination"
            );
            assert!(
                boundary.stat(Path::new("source")) == Ok(Some(expected)),
                "unsupported rename changed source identity"
            );
            assert!(
                std::fs::read(root.join("source")).expect("read unchanged source") == b"source",
                "unsupported rename changed source content"
            );
            assert!(
                listing(root) == vec![std::ffi::OsString::from("source")],
                "unsupported rename changed entries"
            );
        }
    }
}

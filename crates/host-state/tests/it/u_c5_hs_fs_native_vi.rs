#![cfg(unix)]

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_host_state::{fs_boundary::acquire_filesystem_boundary, fs_identity::checked_path};
use wefton_state_ports::filesystem::{AcquisitionRequest, FilesystemBoundary, PinnedEntry};

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        let mut path = std::env::temp_dir();
        let unique = format!(
            "wefton-vi-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        );
        path.push(unique);
        std::fs::create_dir(&path).expect("create fixture");
        Self(path)
    }
    fn boundary(&self) -> Box<dyn FilesystemBoundary> {
        let identity = checked_path(&self.0, false)
            .expect("lease")
            .identity()
            .expect("identity");
        acquire_filesystem_boundary(&AcquisitionRequest {
            registered_source: self.0.clone(),
            authorized_identity: identity,
        })
        .expect("boundary")
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn refusal(error: WeftonError, code: ErrorCode, reason: &str) {
    assert_eq!(error.code, code);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(reason.to_owned()))
    );
}

#[cfg(target_os = "linux")]
#[test]
fn digest_refuses_a_large_file_before_streaming_it() {
    const CHILD: &str = "WEFTON_DIGEST_BOUND_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let status = std::process::Command::new(std::env::current_exe().expect("test binary"))
            .args([
                "u_c5_hs_fs_native_vi::digest_refuses_a_large_file_before_streaming_it",
                "--exact",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .status()
            .expect("run in its own process");
        assert!(status.success(), "isolated test failed");
        return;
    }
    let read_bytes = || {
        std::fs::read_to_string("/proc/self/io")
            .expect("own I/O counters")
            .lines()
            .find_map(|line| line.strip_prefix("rchar: "))
            .expect("read counter")
            .parse::<u64>()
            .expect("counter")
    };
    let root = Scratch::new();
    let file = std::fs::File::create(root.0.join("large")).expect("create file");
    file.set_len(128 * 1024 * 1024).expect("grow file");
    let boundary = root.boundary();
    let before = read_bytes();
    let error = boundary
        .digest_file(Path::new("large"), 64 * 1024 * 1024)
        .expect_err("oversized");
    let read = read_bytes().saturating_sub(before);
    assert_eq!(error.code, ErrorCode::LimitExceeded);
    assert!(read < 8 * 1024 * 1024, "read {read} bytes");
}

#[derive(Debug, PartialEq, Eq)]
enum EntryContents {
    File(Vec<u8>),
    Directory,
    Symlink(PathBuf),
}

fn snapshot(root: &Path) -> Vec<(PathBuf, EntryContents, u64, u64)> {
    fn visit(root: &Path, relative: &Path, entries: &mut Vec<(PathBuf, EntryContents, u64, u64)>) {
        for entry in std::fs::read_dir(root.join(relative)).expect("read directory") {
            let entry = entry.expect("directory entry");
            let path = relative.join(entry.file_name());
            let full = root.join(&path);
            let metadata = std::fs::symlink_metadata(&full).expect("entry metadata");
            let contents = if metadata.file_type().is_symlink() {
                EntryContents::Symlink(std::fs::read_link(&full).expect("read link"))
            } else if metadata.is_dir() {
                EntryContents::Directory
            } else {
                assert!(metadata.is_file(), "unexpected fixture entry type");
                EntryContents::File(std::fs::read(&full).expect("read file"))
            };
            let directory = metadata.is_dir();
            entries.push((path.clone(), contents, metadata.ino(), metadata.nlink()));
            if directory {
                visit(root, &path, entries);
            }
        }
    }
    let mut entries = Vec::new();
    visit(root, Path::new(""), &mut entries);
    entries.sort_by_key(|entry| entry.0.clone());
    entries
}

#[test]
fn existing_file_and_directory_are_exclusive() {
    let root = Scratch::new();
    std::fs::write(root.0.join("file"), b"keep").expect("fixture");
    std::fs::create_dir(root.0.join("dir")).expect("directory");
    let b = root.boundary();
    let before = snapshot(&root.0);
    let Err(e) = b.create_file(Path::new("file"), b"replace", 0o600) else {
        panic!("existing file accepted")
    };
    refusal(e, ErrorCode::Conflict, "EEXIST");
    assert_eq!(snapshot(&root.0), before);
    let before = snapshot(&root.0);
    let Err(e) = b.create_directory(Path::new("dir")) else {
        panic!("existing directory accepted")
    };
    refusal(e, ErrorCode::Conflict, "EEXIST");
    assert_eq!(snapshot(&root.0), before);
    assert_eq!(std::fs::read(root.0.join("file")).expect("read"), b"keep");
}

#[test]
fn created_file_writes_data_and_empty_bytes() {
    let root = Scratch::new();
    let b = root.boundary();
    let mut entry = b
        .create_file(Path::new("file"), b"", 0o600)
        .expect("create");
    entry.write(b"payload", 0o600).expect("write");
    assert_eq!(
        std::fs::read(root.0.join("file")).expect("read"),
        b"payload"
    );
    entry.write(b"", 0o600).expect("empty write");
    assert_eq!(std::fs::read(root.0.join("file")).expect("read"), b"");
}

#[test]
fn rollback_refuses_foreign_replacement() {
    let root = Scratch::new();
    let b = root.boundary();
    let entry = b
        .create_file(Path::new("file"), b"owned", 0o600)
        .expect("create");
    std::fs::rename(root.0.join("file"), root.0.join("owned")).expect("move");
    std::fs::write(root.0.join("file"), b"foreign").expect("replace");
    let before = snapshot(&root.0);
    refusal(
        entry.remove().expect_err("replacement refused"),
        ErrorCode::Forbidden,
        "EUNSAFE",
    );
    assert_eq!(snapshot(&root.0), before);
    assert_eq!(
        std::fs::read(root.0.join("file")).expect("read"),
        b"foreign"
    );
}

#[test]
fn parent_swap_is_refused() {
    let root = Scratch::new();
    std::fs::create_dir(root.0.join("parent")).expect("parent");
    let b = root.boundary();
    let mut entry = b
        .create_file(Path::new("parent/file"), b"owned", 0o600)
        .expect("create");
    std::fs::rename(root.0.join("parent"), root.0.join("old")).expect("move");
    std::fs::create_dir(root.0.join("parent")).expect("replacement");
    std::fs::write(root.0.join("parent/file"), b"foreign").expect("foreign");
    let before = snapshot(&root.0);
    refusal(
        entry.write(b"bad", 0o600).expect_err("swap refused"),
        ErrorCode::Forbidden,
        "EUNSAFE",
    );
    assert_eq!(snapshot(&root.0), before);
    assert_eq!(
        std::fs::read(root.0.join("parent/file")).expect("read"),
        b"foreign"
    );
}

#[test]
fn symlink_destination_is_refused() {
    let root = Scratch::new();
    std::fs::write(root.0.join("target"), b"keep").expect("target");
    crate::link_fixture::fixture_link(
        "target",
        root.0.join("link"),
        wefton_host_state::fs_boundary::LinkKind::File(
            wefton_host_state::fs_boundary::FileFallback::FailClosed,
        ),
    )
    .expect("link");
    let b = root.boundary();
    let before = snapshot(&root.0);
    let Err(e) = b.create_file(Path::new("link"), b"bad", 0o600) else {
        panic!("link accepted")
    };
    refusal(e, ErrorCode::Conflict, "EEXIST");
    assert_eq!(snapshot(&root.0), before);
    assert_eq!(std::fs::read(root.0.join("target")).expect("read"), b"keep");
}

#[test]
fn hard_link_destination_is_refused() {
    let root = Scratch::new();
    std::fs::write(root.0.join("target"), b"keep").expect("target");
    std::fs::hard_link(root.0.join("target"), root.0.join("link")).expect("link");
    let b = root.boundary();
    let before = snapshot(&root.0);
    let Err(e) = b.create_file(Path::new("link"), b"bad", 0o600) else {
        panic!("link accepted")
    };
    refusal(e, ErrorCode::Conflict, "EEXIST");
    assert_eq!(snapshot(&root.0), before);
    assert_eq!(std::fs::read(root.0.join("target")).expect("read"), b"keep");
}

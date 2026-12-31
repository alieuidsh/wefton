use crate::u_c5_hs_fsb2_common::symlink_privilege_available;
use std::path::{Path, PathBuf};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_host_state::fs_boundary::acquire_filesystem_boundary;
use wefton_host_state::fs_identity::checked_path;
use wefton_state_ports::filesystem::{
    AcquisitionRequest, FilesystemBoundary, ListedEntry, ListedKind, PinnedEntry,
};

struct Scratch(PathBuf);
impl Scratch {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("wefton-lk-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create fixture");
        Self(path)
    }
    fn request(&self) -> AcquisitionRequest {
        AcquisitionRequest {
            registered_source: self.0.clone(),
            authorized_identity: checked_path(&self.0, false)
                .unwrap_or_else(|_| panic!("root identity"))
                .identity()
                .expect("root identity"),
        }
    }
    fn boundary(&self) -> Box<dyn FilesystemBoundary> {
        acquire_filesystem_boundary(&self.request()).unwrap_or_else(|_| panic!("acquire fixture"))
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn is_unsafe(error: &WeftonError) -> bool {
    error.code == ErrorCode::Forbidden
        && error.details.get("reason") == Some(&JsonValue::String("EUNSAFE".to_string()))
}

#[test]
fn list_entries_reports_file_directory_and_symlink() {
    if !symlink_privilege_available() {
        eprintln!("SKIP symlink test without symlink privilege (os error 1314)");
        return;
    }
    let root = Scratch::new("basic");
    std::fs::write(root.0.join("a.txt"), b"x").expect("write");
    std::fs::create_dir(root.0.join("d")).expect("dir");
    crate::link_fixture::security_redirect(&root.0.join("d"), &root.0.join("l"))
        .expect("directory link");
    let expected = vec![
        ListedEntry {
            name: PathBuf::from("a.txt"),
            kind: ListedKind::File,
        },
        ListedEntry {
            name: PathBuf::from("d"),
            kind: ListedKind::Directory,
        },
        ListedEntry {
            name: PathBuf::from("l"),
            kind: ListedKind::Symlink,
        },
    ];
    let boundary = root.boundary();
    let got = boundary.list_entries(Path::new("")).expect("list_entries");
    assert!(got == expected, "listed entries differ");
}

#[test]
fn list_entries_does_not_follow_a_link_to_a_file() {
    if !symlink_privilege_available() {
        eprintln!("SKIP symlink test without symlink privilege (os error 1314)");
        return;
    }
    let root = Scratch::new("filelink");
    std::fs::write(root.0.join("t.txt"), b"x").expect("write");
    use wefton_host_state::fs_boundary::{FileFallback, LinkKind};
    let link = root.0.join("f");
    let created = crate::link_fixture::file_link_created(
        crate::link_fixture::fixture_link(
            root.0.join("t.txt"),
            &link,
            LinkKind::File(FileFallback::FailClosed),
        )
        .map(|_| ()),
        &link,
    );
    let boundary = root.boundary();
    let got = boundary.list_entries(Path::new("")).expect("list_entries");
    let kind = got
        .iter()
        .find(|e| e.name == *"f")
        .map(|entry| entry.kind.clone());
    assert_eq!(kind, created.then_some(ListedKind::Symlink));
}

#[test]
fn list_entries_empty_directory_is_empty() {
    let root = Scratch::new("empty");
    let boundary = root.boundary();
    assert!(boundary.list_entries(Path::new("")).unwrap().is_empty());
}

#[test]
fn list_entries_missing_directory_is_not_found() {
    let root = Scratch::new("missing");
    let boundary = root.boundary();
    assert!(
        matches!(boundary.list_entries(Path::new("nope")), Err(ref e) if e.code == ErrorCode::NotFound)
    );
}

#[test]
fn list_entries_of_a_file_is_refused() {
    let root = Scratch::new("filedir");
    std::fs::write(root.0.join("a.txt"), b"x").expect("write");
    let boundary = root.boundary();
    assert!(
        matches!(boundary.list_entries(Path::new("a.txt")), Err(ref e) if e.code == ErrorCode::Forbidden && is_unsafe(e))
    );
}

#[test]
fn list_entries_names_match_list() {
    let root = Scratch::new("names");
    std::fs::write(root.0.join("a.txt"), b"x").expect("write");
    std::fs::create_dir(root.0.join("d")).expect("dir");
    let boundary = root.boundary();
    let names: Vec<PathBuf> = boundary
        .list_entries(Path::new(""))
        .unwrap()
        .into_iter()
        .map(|e| e.name)
        .collect();
    assert!(
        names == boundary.list(Path::new("")).unwrap(),
        "listed names differ"
    );
}

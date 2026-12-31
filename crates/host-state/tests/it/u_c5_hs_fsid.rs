use std::path::{Path, PathBuf};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_host_state::fs_boundary::{HostFilesystemAdapter, host_filesystem_adapter};
use wefton_host_state::fs_identity::{check_file, checked_path, same_entry};
use wefton_state_ports::filesystem::{EntryIdentity, EntryKind, FilesystemPort, PinnedEntry};

struct Scratch(PathBuf);
impl Scratch {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("wefton-fsid-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create fixture");
        Self(path)
    }
    fn adapter(&self) -> HostFilesystemAdapter {
        let root = self.0.canonicalize().expect("absolute fixture root");
        host_filesystem_adapter(&root).expect("bind fixture data root")
    }
    fn file(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, b"fixture").expect("write fixture");
        path
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn listing(path: &Path) -> Vec<std::ffi::OsString> {
    let mut names: Vec<_> = std::fs::read_dir(path)
        .expect("list fixture directory")
        .map(|entry| entry.expect("read fixture entry").file_name())
        .collect();
    names.sort();
    names
}
fn assert_unchanged(path: &Path, bytes: &[u8], directory: &Path, names: &[std::ffi::OsString]) {
    assert!(
        std::fs::read(path).expect("read fixture").as_slice() == bytes,
        "fixture bytes changed"
    );
    assert!(
        listing(directory).as_slice() == names,
        "fixture listing changed"
    );
}
fn lease(path: &Path) -> wefton_host_state::fs_identity::CheckedPathLease {
    checked_path(path, false).unwrap_or_else(|_| panic!("expected checked path"))
}
fn assert_unsafe(error: WeftonError) {
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert!(error.details.get("reason") == Some(&JsonValue::String("EUNSAFE".to_string())));
}
fn unsafe_result(result: Result<(), WeftonError>) {
    match result {
        Err(error) => assert_unsafe(error),
        Ok(()) => panic!("expected unsafe refusal"),
    }
}
fn unsafe_path(path: &Path) {
    match checked_path(path, false) {
        Err(error) => assert_unsafe(error),
        Ok(_) => panic!("expected unsafe refusal"),
    }
}

fn assert_path(error: WeftonError, path: &Path, cause: &str) {
    assert_unsafe(error.clone());
    let path = path.to_string_lossy();
    let path = path.strip_prefix(r"\\?\").unwrap_or(&path);
    assert_eq!(error.details["path"], JsonValue::String(path.into()));
    assert_eq!(error.details["cause"], JsonValue::String(cause.into()));
    assert!(error.message.contains(path), "{}", error.message);
}

#[test]
fn entry_stat_returns_checked_file_metadata() {
    let scratch = Scratch::new("entry-stat");
    let file = scratch.file("f");
    let expected = std::fs::metadata(&file)
        .expect("metadata")
        .modified()
        .expect("mtime");
    let stat = scratch.adapter().entry_stat(&file).expect("entry stat");
    assert_eq!(stat.link_count, 1);
    assert_eq!(stat.modified, expected);
}

#[cfg(unix)]
#[test]
fn entry_stat_refuses_a_symlink() {
    let scratch = Scratch::new("entry-stat-symlink");
    let file = scratch.file("f");
    let link = scratch.0.join("link");
    crate::link_fixture::fixture_link(
        file,
        &link,
        wefton_host_state::fs_boundary::LinkKind::File(
            wefton_host_state::fs_boundary::FileFallback::FailClosed,
        ),
    )
    .expect("symlink");
    let error = match scratch.adapter().entry_stat(&link) {
        Ok(_) => panic!("expected unsafe refusal"),
        Err(error) => error,
    };
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("EUNSAFE".to_string()))
    );
}

#[test]
fn same_file_twice() {
    let scratch = Scratch::new("same");
    let file = scratch.file("f");
    let a = lease(&file).identity().expect("first identity");
    let b = lease(&file).identity().expect("second identity");
    assert!(same_entry(&a, &b));
}
#[test]
fn same_file_lexical_paths() {
    let scratch = Scratch::new("lexical");
    let file = scratch.file("f");
    let a = lease(&file).identity().expect("identity");
    let b = lease(&scratch.0.join(".").join("f"))
        .identity()
        .expect("identity");
    assert!(same_entry(&a, &b));
}
#[cfg(windows)]
#[test]
fn same_file_windows_case_variant() {
    let scratch = Scratch::new("case");
    let dir = scratch.0.join("CaseDir");
    std::fs::create_dir(&dir).expect("create folder");
    let file = dir.join("f");
    std::fs::write(&file, b"fixture").expect("write fixture");
    let a = lease(&file).identity().expect("identity");
    let b = lease(&scratch.0.join("casedir").join("f"))
        .identity()
        .expect("identity");
    assert!(same_entry(&a, &b));
}
#[test]
fn distinct_files_unequal() {
    let scratch = Scratch::new("different");
    let a = scratch.file("a");
    let b = scratch.file("b");
    assert!(!same_entry(
        &lease(&a).identity().expect("identity"),
        &lease(&b).identity().expect("identity")
    ));
}
#[test]
fn different_kind_unequal() {
    let a = EntryIdentity {
        device: 1,
        inode: 2,
        birth_time: std::time::UNIX_EPOCH,
        kind: EntryKind::File,
    };
    let mut b = a.clone();
    b.kind = EntryKind::Directory;
    assert!(!same_entry(&a, &b));
}
#[test]
fn unchanged_file_control() {
    let scratch = Scratch::new("unchanged");
    let file = scratch.file("f");
    let checked = lease(&file);
    checked.check().unwrap_or_else(|_| panic!("check failed"));
    check_file(&checked, &std::fs::File::open(&file).expect("open fixture"))
        .unwrap_or_else(|_| panic!("file check failed"));
    assert!(checked.identity().is_some());
}
#[test]
fn swapped_leaf_refused() {
    let scratch = Scratch::new("swap");
    let file = scratch.file("f");
    let replacement = scratch.file("replacement");
    let checked = lease(&file);
    std::fs::rename(&replacement, &file).expect("replace fixture");
    let bytes = std::fs::read(&file).expect("read fixture");
    let names = listing(&scratch.0);
    assert!(
        matches!(checked.check(), Err(ref error) if error.code == ErrorCode::Forbidden && error.details.get("reason") == Some(&JsonValue::String("EUNSAFE".to_string())))
    );
    assert_unchanged(&file, &bytes, &scratch.0, &names);
    unsafe_result(check_file(
        &checked,
        &std::fs::File::open(&file).expect("open replacement"),
    ));
    assert_unchanged(&file, &bytes, &scratch.0, &names);
}
#[test]
fn swapped_ancestor_refused() {
    let scratch = Scratch::new("ancestor");
    let dir = scratch.0.join("sub");
    std::fs::create_dir(&dir).expect("create folder");
    let file = dir.join("f");
    std::fs::write(&file, b"old").expect("write fixture");
    let checked = lease(&file);
    std::fs::rename(&dir, scratch.0.join("old")).expect("rename folder");
    std::fs::create_dir(&dir).expect("new folder");
    std::fs::write(&file, b"new").expect("write replacement");
    let old_file = scratch.0.join("old").join("f");
    let bytes = std::fs::read(&file).expect("read replacement");
    let old_bytes = std::fs::read(&old_file).expect("read original");
    let names = listing(&scratch.0);
    let new_names = listing(&dir);
    let old_names = listing(&scratch.0.join("old"));
    assert_path(checked.check_parents().unwrap_err(), &dir, "changed");
    assert_unchanged(&file, &bytes, &scratch.0, &names);
    assert_unchanged(&file, &bytes, &dir, &new_names);
    assert_unchanged(&old_file, &old_bytes, &scratch.0.join("old"), &old_names);
}
#[test]
fn hard_link_refused_without_effects() {
    let scratch = Scratch::new("hardlink");
    let file = scratch.file("f");
    let other = scratch.0.join("other");
    std::fs::hard_link(&file, &other).expect("hard link");
    let mut before: Vec<_> = std::fs::read_dir(&scratch.0)
        .expect("list")
        .map(|entry| entry.expect("entry").file_name())
        .collect();
    before.sort();
    unsafe_path(&file);
    assert!(std::fs::read(&file).expect("read fixture").as_slice() == b"fixture");
    let mut after: Vec<_> = std::fs::read_dir(&scratch.0)
        .expect("list")
        .map(|entry| entry.expect("entry").file_name())
        .collect();
    after.sort();
    assert!(before == after, "folder listing changed");
}
#[test]
fn single_link_control() {
    let scratch = Scratch::new("single");
    let file = scratch.file("f");
    assert!(lease(&file).identity().is_some());
}
#[cfg(unix)]
#[test]
fn symlink_leaf_refused() {
    let scratch = Scratch::new("symlink-leaf");
    let file = scratch.file("f");
    let link = scratch.0.join("link");
    crate::link_fixture::fixture_link(
        file,
        &link,
        wefton_host_state::fs_boundary::LinkKind::File(
            wefton_host_state::fs_boundary::FileFallback::FailClosed,
        ),
    )
    .expect("symlink");
    let error = checked_path(&link, false).unwrap_err();
    assert!(
        !error
            .message
            .contains(&*scratch.0.join("f").to_string_lossy())
    );
    assert_path(error, &link, "link");
}
#[cfg(unix)]
#[test]
fn symlink_ancestor_refused() {
    let scratch = Scratch::new("symlink-parent");
    let dir = scratch.0.join("dir");
    std::fs::create_dir(&dir).expect("create folder");
    std::fs::write(dir.join("f"), b"fixture").expect("write fixture");
    let link = scratch.0.join("link");
    crate::link_fixture::fixture_link(
        dir,
        &link,
        wefton_host_state::fs_boundary::LinkKind::Directory,
    )
    .expect("symlink");
    unsafe_path(&link.join("f"));
}
#[cfg(unix)]
#[test]
fn fifo_leaf_refused() {
    let scratch = Scratch::new("fifo");
    let path = scratch.0.join("fifo");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&path)
            .status()
            .expect("mkfifo")
            .success()
    );
    assert_path(
        checked_path(&path, false).unwrap_err(),
        &path,
        "special_file",
    );
}

#[test]
fn fs_identity_refusal_hides_a_secret_in_the_path() {
    let scratch = Scratch::new("redact-path");
    let name = format!("fixture-path-marker-{}", std::process::id());
    let _secret = wefton_foundation::redact::remember_scoped_secret(&name).unwrap();
    let file = scratch.file(&name);
    std::fs::hard_link(&file, scratch.0.join("another-name")).unwrap();
    let error = checked_path(&file, false).unwrap_err();
    assert!(!error.message.contains(&name));
    assert!(!format!("{:?}", error.details).contains(&name));
    assert_eq!(
        error.details["cause"],
        JsonValue::String("hard_link".into())
    );
}
#[cfg(windows)]
#[test]
fn junction_ancestor_refused() {
    let scratch = Scratch::new("junction");
    let dir = scratch.0.join("dir");
    std::fs::create_dir(&dir).expect("create folder");
    std::fs::write(dir.join("f"), b"fixture").expect("write fixture");
    let link = scratch.0.join("link");
    crate::link_fixture::security_redirect(&dir, &link).expect("junction");
    unsafe_path(&link.join("f"));
}
#[cfg(windows)]
#[test]
fn junction_escape_refused() {
    let scratch = Scratch::new("junction-escape");
    let outside =
        std::env::temp_dir().join(format!("wefton-fsid-outside-{}-escape", std::process::id()));
    let _ = std::fs::remove_dir_all(&outside);
    std::fs::create_dir_all(&outside).expect("create outside folder");
    std::fs::write(outside.join("f"), b"outside").expect("write fixture");
    let link = scratch.0.join("link");
    assert!(
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&outside)
            .status()
            .expect("junction")
            .success()
    );
    unsafe_path(&link.join("f"));
    unsafe_path(&link);
    assert_eq!(
        std::fs::read(outside.join("f")).expect("outside intact"),
        b"outside"
    );
    let _ = std::fs::remove_dir_all(&outside);
}
#[test]
fn missing_allowed_no_create() {
    let scratch = Scratch::new("missing-ok");
    let path = scratch.0.join("missing");
    let checked = checked_path(&path, true).unwrap_or_else(|_| panic!("missing leaf refused"));
    assert!(checked.identity().is_none());
    assert!(!path.exists());
}
#[test]
fn missing_disallowed_no_create() {
    let scratch = Scratch::new("missing-error");
    let path = scratch.0.join("missing");
    assert!(checked_path(&path, false).is_err());
    assert!(!path.exists());
}
#[test]
fn adapter_returns_matching_identity() {
    let scratch = Scratch::new("adapter");
    let path = scratch.file("f");
    let a = lease(&path).identity().expect("identity");
    let b = scratch
        .adapter()
        .checked_path(&path, false)
        .unwrap_or_else(|_| panic!("adapter failed"))
        .identity()
        .expect("identity");
    assert!(same_entry(&a, &b));
}

#[test]
fn missing_leaf_created_after_lease_refused() {
    let scratch = Scratch::new("missing-replaced");
    let path = scratch.0.join("missing");
    let checked = checked_path(&path, true).unwrap_or_else(|_| panic!("missing leaf refused"));
    std::fs::write(&path, b"new").expect("create fixture");
    let bytes = std::fs::read(&path).expect("read fixture");
    let names = listing(&scratch.0);
    assert!(
        matches!(checked.check(), Err(ref error) if error.code == ErrorCode::Forbidden && error.details.get("reason") == Some(&JsonValue::String("EUNSAFE".to_string())))
    );
    assert_unchanged(&path, &bytes, &scratch.0, &names);
}

#[test]
fn empty_path_fails() {
    assert!(checked_path(Path::new(""), false).is_err());
    assert!(Path::new("").as_os_str().is_empty());
}
#[test]
fn whitespace_path_is_handled() {
    let scratch = Scratch::new("whitespace");
    let path = scratch.0.join("   ");
    if path.is_dir() {
        let checked = lease(&path);
        assert!(matches!(
            checked.identity(),
            Some(EntryIdentity {
                kind: EntryKind::Directory,
                ..
            })
        ));
    } else {
        std::fs::write(&path, b"fixture").expect("write fixture");
        assert!(lease(&path).identity().is_some());
    }
}
#[test]
fn unicode_path_is_handled() {
    let scratch = Scratch::new("unicode");
    let path = scratch.file("文件");
    assert!(lease(&path).identity().is_some());
}
#[test]
fn parent_check_control() {
    let scratch = Scratch::new("parent-control");
    let path = scratch.file("f");
    assert!(lease(&path).check_parents().is_ok());
    assert!(path.is_file());
}
#[test]
fn missing_check_control() {
    let scratch = Scratch::new("missing-control");
    let path = scratch.0.join("missing");
    let checked = checked_path(&path, true).unwrap_or_else(|_| panic!("missing leaf refused"));
    assert!(checked.check().is_ok());
    assert!(!path.exists());
}
#[test]
fn allow_missing_present_control() {
    let scratch = Scratch::new("present-control");
    let path = scratch.file("f");
    assert!(
        checked_path(&path, true)
            .unwrap_or_else(|_| panic!("present leaf refused"))
            .identity()
            .is_some()
    );
}
#[test]
fn same_entry_second_control() {
    let identity = EntryIdentity {
        device: 1,
        inode: 2,
        birth_time: std::time::UNIX_EPOCH,
        kind: EntryKind::File,
    };
    assert!(same_entry(&identity, &identity));
}

#[test]
fn missing_path_allowed_edge() {
    let scratch = Scratch::new("missing-path-edge");
    let path = scratch.0.join("missing");
    assert!(
        checked_path(&path, true)
            .unwrap_or_else(|_| panic!("missing leaf refused"))
            .identity()
            .is_none()
    );
    assert!(!path.exists());
}
#[test]
fn missing_path_refused_edge() {
    let scratch = Scratch::new("missing-path-refused");
    let path = scratch.0.join("missing");
    assert!(checked_path(&path, false).is_err());
    assert!(!path.exists());
}
#[test]
fn adapter_empty_path() {
    let scratch = Scratch::new("adapter-empty");
    assert!(
        scratch
            .adapter()
            .checked_path(Path::new(""), false)
            .is_err()
    );
    assert!(Path::new("").as_os_str().is_empty());
}
#[test]
fn adapter_missing_allowed() {
    let scratch = Scratch::new("adapter-missing");
    let path = scratch.0.join("missing");
    assert!(
        scratch
            .adapter()
            .checked_path(&path, true)
            .unwrap_or_else(|_| panic!("missing path refused"))
            .identity()
            .is_none()
    );
    assert!(!path.exists());
}
#[test]
fn adapter_missing_refused() {
    let scratch = Scratch::new("adapter-missing-refused");
    let path = scratch.0.join("missing");
    assert!(scratch.adapter().checked_path(&path, false).is_err());
    assert!(!path.exists());
}
#[test]
fn adapter_unicode_path() {
    let scratch = Scratch::new("adapter-unicode");
    let path = scratch.file("文件");
    assert!(
        scratch
            .adapter()
            .checked_path(&path, false)
            .unwrap_or_else(|_| panic!("adapter failed"))
            .identity()
            .is_some()
    );
}
#[test]
fn adapter_whitespace_path() {
    let scratch = Scratch::new("adapter-whitespace");
    let path = scratch.0.join("   ");
    if path.is_dir() {
        assert!(matches!(
            scratch
                .adapter()
                .checked_path(&path, false)
                .unwrap_or_else(|_| panic!("adapter failed"))
                .identity(),
            Some(EntryIdentity {
                kind: EntryKind::Directory,
                ..
            })
        ));
    } else {
        std::fs::write(&path, b"fixture").expect("write fixture");
        assert!(
            scratch
                .adapter()
                .checked_path(&path, false)
                .unwrap_or_else(|_| panic!("adapter failed"))
                .identity()
                .is_some()
        );
    }
}

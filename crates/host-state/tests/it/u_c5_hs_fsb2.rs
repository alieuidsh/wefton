use crate::u_c5_hs_fsb2_common;

use crate::link_fixture::file_link_created;
use std::path::Path;
use u_c5_hs_fsb2_common::{Scratch, assert_issued_rename, listing};
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_host_state::fs_boundary::{cleanup_created_boundary, create_filesystem_boundary};
use wefton_host_state::fs_identity::checked_path;
use wefton_state_ports::filesystem::{EntryKind, PinnedEntry};

#[test]
fn absent_tree_returns_false() {
    let root = Scratch::new("absent");
    let boundary = root.boundary();
    let before = listing(&root.0);
    assert!(matches!(
        boundary.remove_tree_expect(Path::new("missing"), &boundary.identity()),
        Ok(false)
    ));
    assert!(listing(&root.0) == before);
}

#[test]
fn mismatched_tree_is_preserved() {
    let root = Scratch::new("mismatch");
    std::fs::create_dir(root.0.join("tree")).expect("create directory");
    std::fs::write(root.0.join("tree/file"), b"keep").expect("write fixture");
    let boundary = root.boundary();
    let before = listing(&root.0);
    let children = listing(&root.0.join("tree"));
    assert!(matches!(
        boundary.remove_tree_expect(Path::new("tree"), &boundary.identity()),
        Err(ref error) if error.code == ErrorCode::Forbidden
            && error.details.get("reason") == Some(&JsonValue::String("entry_identity_mismatch".to_string()))
    ));
    assert!(listing(&root.0) == before);
    assert!(listing(&root.0.join("tree")) == children);
    assert!(std::fs::read(root.0.join("tree/file")).expect("read fixture") == b"keep");
}

#[test]
fn matching_tree_is_removed() {
    let root = Scratch::new("matching");
    std::fs::create_dir(root.0.join("tree")).expect("create directory");
    std::fs::write(root.0.join("tree/file"), b"keep").expect("write fixture");
    let boundary = root.boundary();
    let expected = boundary
        .stat(Path::new("tree"))
        .expect("stat")
        .expect("identity");
    let result = boundary.remove_tree_expect(Path::new("tree"), &expected);
    if let Err(ref error) = result {
        let reason = match error.details.get("reason") {
            Some(JsonValue::String(reason)) => reason.as_str(),
            _ => "none",
        };
        eprintln!(
            "remove_tree_expect error: code {:?}, reason {}",
            error.code, reason
        );
    }
    assert!(matches!(result, Ok(true)));
    assert!(!root.0.join("tree").exists());
    assert!(listing(&root.0).is_empty());
}

#[test]
fn nested_matching_tree_is_removed() {
    let root = Scratch::new("nested-matching");
    std::fs::create_dir_all(root.0.join("parent/tree/branch")).expect("create directories");
    std::fs::write(root.0.join("parent/tree/branch/file"), b"remove").expect("write fixture");
    std::fs::write(root.0.join("parent/keep"), b"keep").expect("write sibling");
    let boundary = root.boundary();
    let relative = Path::new("parent/tree");
    let expected = boundary.stat(relative).expect("stat").expect("identity");
    assert!(matches!(
        boundary.remove_tree_expect(relative, &expected),
        Ok(true)
    ));
    assert!(
        listing(&root.0) == vec![std::ffi::OsString::from("parent")],
        "root listing changed"
    );
    assert!(
        listing(&root.0.join("parent")) == vec![std::ffi::OsString::from("keep")],
        "parent listing changed"
    );
    assert!(
        std::fs::read(root.0.join("parent/keep")).expect("read sibling") == b"keep",
        "sibling content changed"
    );
}

#[test]
fn read_link_on_regular_file_returns_none() {
    let root = Scratch::new("read-not-link");
    std::fs::write(root.0.join("target"), b"keep").expect("write fixture");
    let boundary = root.boundary();
    assert!(matches!(boundary.read_link(Path::new("target")), Ok(None)));
    assert!(std::fs::read(root.0.join("target")).expect("read fixture") == b"keep");
}

#[test]
fn create_owned_file() {
    let root = Scratch::new("owned-file-create");
    let boundary = root.boundary();
    let _entry = boundary
        .create_file(Path::new("file"), b"first", 0o600)
        .unwrap_or_else(|_| panic!("create file"));
    assert!(std::fs::read(root.0.join("file")).expect("read fixture") == b"first");
}

#[test]
fn write_owned_file() {
    let root = Scratch::new("owned-file-write");
    let boundary = root.boundary();
    let mut entry = boundary
        .create_file(Path::new("file"), b"first", 0o600)
        .unwrap_or_else(|_| panic!("create file"));
    entry
        .write(b"second", 0o600)
        .unwrap_or_else(|_| panic!("write file"));
    assert!(std::fs::read(root.0.join("file")).expect("read fixture") == b"second");
}

#[test]
fn create_file_existing_is_conflict() {
    let root = Scratch::new("create-existing-file");
    std::fs::write(root.0.join("file"), b"keep").expect("write fixture");
    let boundary = root.boundary();
    let before = listing(&root.0);
    assert!(
        matches!(boundary.create_file(Path::new("file"), b"new", 0o600), Err(ref error)
        if error.code == ErrorCode::Conflict
        && error.details.get("reason") == Some(&JsonValue::String("EEXIST".to_string())))
    );
    assert!(listing(&root.0) == before);
    assert!(std::fs::read(root.0.join("file")).expect("read fixture") == b"keep");
}

#[test]
fn create_owned_directory() {
    let root = Scratch::new("owned-directory-create");
    let boundary = root.boundary();
    let _entry = boundary
        .create_directory(Path::new("dir"))
        .unwrap_or_else(|_| panic!("create directory"));
    assert!(root.0.join("dir").is_dir());
}

#[test]
fn remove_owned_directory() {
    let root = Scratch::new("owned-directory-remove");
    let boundary = root.boundary();
    let entry = boundary
        .create_directory(Path::new("dir"))
        .unwrap_or_else(|_| panic!("create directory"));
    entry
        .remove()
        .unwrap_or_else(|_| panic!("remove directory"));
    assert!(!root.0.join("dir").exists());
}

#[test]
fn remove_nonempty_owned_directory_restores_name() {
    let root = Scratch::new("owned-directory-nonempty");
    let boundary = root.boundary();
    let entry = boundary
        .create_directory(Path::new("dir"))
        .unwrap_or_else(|_| panic!("create directory"));
    std::fs::write(root.0.join("dir/file"), b"keep").expect("write fixture");
    let before = listing(&root.0);
    assert!(matches!(entry.remove(), Err(ref error) if error.code == ErrorCode::IoError));
    assert!(listing(&root.0) == before);
    assert!(std::fs::read(root.0.join("dir/file")).expect("read fixture") == b"keep");
}

#[test]
fn create_directory_existing_is_conflict() {
    let root = Scratch::new("create-existing-directory");
    std::fs::create_dir(root.0.join("dir")).expect("create directory");
    std::fs::write(root.0.join("dir/file"), b"keep").expect("write fixture");
    let boundary = root.boundary();
    let before = listing(&root.0);
    let children = listing(&root.0.join("dir"));
    assert!(
        matches!(boundary.create_directory(Path::new("dir")), Err(ref error)
        if error.code == ErrorCode::Conflict
        && error.details.get("reason") == Some(&JsonValue::String("EEXIST".to_string())))
    );
    assert!(listing(&root.0) == before);
    assert!(listing(&root.0.join("dir")) == children);
    assert!(std::fs::read(root.0.join("dir/file")).expect("read fixture") == b"keep");
}

#[test]
fn owned_write_refuses_swapped_file() {
    let root = Scratch::new("owned-write-swap");
    let boundary = root.boundary();
    let mut entry = boundary
        .create_file(Path::new("file"), b"original", 0o600)
        .unwrap_or_else(|_| panic!("create file"));
    std::fs::rename(root.0.join("file"), root.0.join("original")).expect("move original");
    std::fs::write(root.0.join("file"), b"replacement").expect("write replacement");
    let before = listing(&root.0);
    assert!(matches!(entry.write(b"new", 0o600), Err(ref error)
        if error.code == ErrorCode::Forbidden
        && error.details.get("reason") == Some(&JsonValue::String("EUNSAFE".to_string()))));
    assert!(listing(&root.0) == before);
    assert!(std::fs::read(root.0.join("file")).expect("read replacement") == b"replacement");
    assert!(std::fs::read(root.0.join("original")).expect("read original") == b"original");
}

#[test]
fn owned_remove_refuses_swapped_file() {
    let root = Scratch::new("owned-remove-swap");
    let boundary = root.boundary();
    let entry = boundary
        .create_file(Path::new("file"), b"original", 0o600)
        .unwrap_or_else(|_| panic!("create file"));
    std::fs::rename(root.0.join("file"), root.0.join("original")).expect("move original");
    std::fs::write(root.0.join("file"), b"replacement").expect("write replacement");
    let before = listing(&root.0);
    assert!(matches!(entry.remove(), Err(ref error)
        if error.code == ErrorCode::Forbidden
        && error.details.get("reason") == Some(&JsonValue::String("EUNSAFE".to_string()))));
    assert!(listing(&root.0) == before);
    assert!(std::fs::read(root.0.join("file")).expect("read replacement") == b"replacement");
    assert!(std::fs::read(root.0.join("original")).expect("read original") == b"original");
}

#[test]
fn remove_owned_file() {
    let root = Scratch::new("owned-remove");
    let boundary = root.boundary();
    let entry = boundary
        .create_file(Path::new("file"), b"original", 0o600)
        .unwrap_or_else(|_| panic!("create file"));
    entry.remove().unwrap_or_else(|_| panic!("remove file"));
    assert!(!root.0.join("file").exists());
}

#[test]
fn acquire_owned_identity_cases() {
    for (name, scratch, file, label) in [
        (
            "acquire_owned_matching_identity",
            "acquire-owned",
            "file",
            "review-copy",
        ),
        (
            "edge_ownership_ref_valid",
            "ownership-valid",
            "file",
            "label",
        ),
        (
            "edge_ownership_ref_whitespace",
            "ownership-whitespace",
            "file",
            " ",
        ),
        (
            "edge_ownership_ref_unicode",
            "ownership-unicode",
            "file",
            "é",
        ),
        (
            "edge_acquire_owned_unicode_relative",
            "acquire-unicode-relative",
            "é",
            "label",
        ),
        (
            "edge_acquire_owned_valid_relative",
            "acquire-valid-relative",
            "file",
            "label",
        ),
    ] {
        let _case_on_panic = crate::case_on_panic::CaseOnPanic(name);
        let root = Scratch::new(scratch);
        std::fs::write(root.0.join(file), b"keep").expect("write fixture");
        let boundary = root.boundary();
        let expected = boundary
            .stat(Path::new(file))
            .expect("stat")
            .expect("identity");
        let entry = boundary
            .acquire_owned(Path::new(file), &expected, label)
            .unwrap_or_else(|_| panic!("{name}: acquire fixture"));
        assert!(entry.identity() == expected, "{name}");
    }
}

#[test]
fn acquire_owned_mismatched_identity_refused() {
    let root = Scratch::new("acquire-mismatch");
    std::fs::write(root.0.join("file"), b"keep").expect("write fixture");
    let boundary = root.boundary();
    let before = listing(&root.0);
    assert!(
        matches!(boundary.acquire_owned(Path::new("file"), &boundary.identity(), "review-copy"), Err(ref error)
        if error.code == ErrorCode::Forbidden
        && error.details.get("reason") == Some(&JsonValue::String("EUNSAFE".to_string())))
    );
    assert!(listing(&root.0) == before);
    assert!(std::fs::read(root.0.join("file")).expect("read fixture") == b"keep");
}

#[test]
fn acquire_owned_empty_reference_refused() {
    let root = Scratch::new("acquire-empty");
    std::fs::write(root.0.join("file"), b"keep").expect("write fixture");
    let boundary = root.boundary();
    let expected = boundary
        .stat(Path::new("file"))
        .expect("stat")
        .expect("identity");
    let before = listing(&root.0);
    assert!(
        matches!(boundary.acquire_owned(Path::new("file"), &expected, ""), Err(ref error)
        if error.code == ErrorCode::Forbidden
        && error.details.get("reason") == Some(&JsonValue::String("EUNSAFE".to_string())))
    );
    assert!(listing(&root.0) == before);
    assert!(std::fs::read(root.0.join("file")).expect("read fixture") == b"keep");
}

#[test]
fn edge_remove_tree_expect_empty() {
    let root = Scratch::new("edge-remove_tree_expect-empty");
    let boundary = root.boundary();
    let path = Path::new("");
    let before = listing(&root.0);
    let result = boundary.remove_tree_expect(path, &boundary.identity());
    assert!(
        matches!(result, Err(ref error) if error.code == ErrorCode::Forbidden && error.details.get("reason") == Some(&JsonValue::String("EUNSAFE".to_string())))
    );
    assert!(listing(&root.0) == before);
}

#[test]
fn edge_remove_tree_expect_whitespace() {
    let root = Scratch::new("edge-remove_tree_expect-whitespace");
    let boundary = root.boundary();
    let path = Path::new(" ");
    let before = listing(&root.0);
    let result = boundary.remove_tree_expect(path, &boundary.identity());
    #[cfg(windows)]
    assert!(
        matches!(result, Err(ref error) if error.code == ErrorCode::Forbidden && error.details.get("reason") == Some(&JsonValue::String("EUNSAFE".to_string())))
    );
    #[cfg(not(windows))]
    assert!(matches!(result, Ok(false)));
    #[cfg(windows)]
    assert!(listing(&root.0) == before);
    #[cfg(not(windows))]
    assert!(listing(&root.0) == before);
}

#[test]
fn edge_remove_tree_expect_unicode() {
    let root = Scratch::new("edge-remove_tree_expect-unicode");
    let boundary = root.boundary();
    let path = Path::new("é");
    let result = boundary.remove_tree_expect(path, &boundary.identity());
    assert!(matches!(result, Ok(false)));
}

#[test]
fn edge_read_link_empty() {
    let root = Scratch::new("edge-read_link-empty");
    let boundary = root.boundary();
    let path = Path::new("");
    let before = listing(&root.0);
    let result = boundary.read_link(path);
    assert!(
        matches!(result, Err(ref error) if error.code == ErrorCode::Forbidden && error.details.get("reason") == Some(&JsonValue::String("EUNSAFE".to_string())))
    );
    assert!(listing(&root.0) == before);
}

#[test]
fn edge_read_link_whitespace() {
    let root = Scratch::new("edge-read_link-whitespace");
    #[cfg(not(windows))]
    std::fs::write(root.0.join(" "), b"keep").expect("write fixture");
    let boundary = root.boundary();
    let path = Path::new(" ");
    let before = listing(&root.0);
    let result = boundary.read_link(path);
    #[cfg(windows)]
    assert!(
        matches!(result, Err(ref error) if error.code == ErrorCode::Forbidden && error.details.get("reason") == Some(&JsonValue::String("EUNSAFE".to_string())))
    );
    #[cfg(not(windows))]
    assert!(matches!(result, Ok(None)));
    #[cfg(windows)]
    assert!(listing(&root.0) == before);
    #[cfg(not(windows))]
    assert!(listing(&root.0) == before);
}

#[test]
fn edge_read_link_unicode() {
    let root = Scratch::new("edge-read_link-unicode");
    std::fs::write(root.0.join("é"), b"keep").expect("write fixture");
    let boundary = root.boundary();
    let path = Path::new("é");
    let result = boundary.read_link(path);
    assert!(matches!(result, Ok(None)));
}

#[test]
fn edge_read_link_missing() {
    let root = Scratch::new("edge-read_link-missing");
    let boundary = root.boundary();
    let path = Path::new("unknown");
    let before = listing(&root.0);
    let result = boundary.read_link(path);
    assert!(matches!(result, Err(ref error) if error.code == ErrorCode::NotFound));
    assert!(listing(&root.0) == before);
}

#[test]
fn edge_create_file_empty() {
    let root = Scratch::new("edge-create_file-empty");
    let boundary = root.boundary();
    let path = Path::new("");
    let before = listing(&root.0);
    let result = boundary.create_file(path, b"edge", 0o600);
    assert!(
        matches!(result, Err(ref error) if error.code == ErrorCode::Forbidden && error.details.get("reason") == Some(&JsonValue::String("EUNSAFE".to_string())))
    );
    assert!(listing(&root.0) == before);
}

#[test]
fn edge_create_file_whitespace() {
    let root = Scratch::new("edge-create_file-whitespace");
    let boundary = root.boundary();
    let path = Path::new(" ");
    #[cfg(windows)]
    let before = listing(&root.0);
    let result = boundary.create_file(path, b"edge", 0o600);
    #[cfg(windows)]
    assert!(
        matches!(result, Err(ref error) if error.code == ErrorCode::Forbidden && error.details.get("reason") == Some(&JsonValue::String("EUNSAFE".to_string())))
    );
    #[cfg(not(windows))]
    let entry = result.expect("create file");
    #[cfg(not(windows))]
    assert_eq!(entry.identity().kind, EntryKind::File);
    #[cfg(not(windows))]
    assert_eq!(
        Some(entry.identity()),
        boundary.stat(path).expect("stat created file")
    );
    #[cfg(windows)]
    assert!(listing(&root.0) == before);
    #[cfg(not(windows))]
    assert!(std::fs::read(root.0.join(path)).expect("read fixture") == b"edge");
}

#[test]
fn edge_create_file_unicode() {
    let root = Scratch::new("edge-create_file-unicode");
    let boundary = root.boundary();
    let path = Path::new("é");
    let result = boundary.create_file(path, b"edge", 0o600);
    let entry = result.expect("create file");
    assert_eq!(entry.identity().kind, EntryKind::File);
    assert_eq!(
        Some(entry.identity()),
        boundary.stat(path).expect("stat created file")
    );
    assert!(std::fs::read(root.0.join(path)).expect("read fixture") == b"edge");
}

#[test]
fn edge_create_file_missing() {
    let root = Scratch::new("edge-create_file-missing");
    let boundary = root.boundary();
    let path = Path::new("unknown");
    let result = boundary.create_file(path, b"edge", 0o600);
    let entry = result.expect("create file");
    assert_eq!(entry.identity().kind, EntryKind::File);
    assert_eq!(
        Some(entry.identity()),
        boundary.stat(path).expect("stat created file")
    );
    assert!(std::fs::read(root.0.join(path)).expect("read fixture") == b"edge");
}

#[test]
fn edge_create_directory_empty() {
    let root = Scratch::new("edge-create_directory-empty");
    let boundary = root.boundary();
    let path = Path::new("");
    let before = listing(&root.0);
    let result = boundary.create_directory(path);
    assert!(
        matches!(result, Err(ref error) if error.code == ErrorCode::Forbidden && error.details.get("reason") == Some(&JsonValue::String("EUNSAFE".to_string())))
    );
    assert!(listing(&root.0) == before);
}

#[test]
fn edge_create_directory_whitespace() {
    let root = Scratch::new("edge-create_directory-whitespace");
    let boundary = root.boundary();
    let path = Path::new(" ");
    #[cfg(windows)]
    let before = listing(&root.0);
    let result = boundary.create_directory(path);
    #[cfg(windows)]
    assert!(
        matches!(result, Err(ref error) if error.code == ErrorCode::Forbidden && error.details.get("reason") == Some(&JsonValue::String("EUNSAFE".to_string())))
    );
    #[cfg(not(windows))]
    let entry = result.expect("create directory");
    #[cfg(not(windows))]
    assert_eq!(entry.identity().kind, EntryKind::Directory);
    #[cfg(not(windows))]
    assert_eq!(
        Some(entry.identity()),
        boundary.stat(path).expect("stat created directory")
    );
    #[cfg(windows)]
    assert!(listing(&root.0) == before);
    #[cfg(not(windows))]
    assert!(root.0.join(path).is_dir());
}

#[test]
fn edge_create_directory_unicode() {
    let root = Scratch::new("edge-create_directory-unicode");
    let boundary = root.boundary();
    let path = Path::new("é");
    let result = boundary.create_directory(path);
    let entry = result.expect("create directory");
    assert_eq!(entry.identity().kind, EntryKind::Directory);
    assert_eq!(
        Some(entry.identity()),
        boundary.stat(path).expect("stat created directory")
    );
    assert!(root.0.join(path).is_dir());
}

#[test]
fn edge_create_directory_missing() {
    let root = Scratch::new("edge-create_directory-missing");
    let boundary = root.boundary();
    let path = Path::new("unknown");
    let result = boundary.create_directory(path);
    let entry = result.expect("create directory");
    assert_eq!(entry.identity().kind, EntryKind::Directory);
    assert_eq!(
        Some(entry.identity()),
        boundary.stat(path).expect("stat created directory")
    );
    assert!(root.0.join(path).is_dir());
}

#[test]
fn edge_remove_tree_expect_valid_relative() {
    let root = Scratch::new("edge-remove-tree-valid");
    let boundary = root.boundary();
    assert!(matches!(
        boundary.remove_tree_expect(Path::new("tree"), &boundary.identity()),
        Ok(false)
    ));
    assert!(listing(&root.0).is_empty());
}

#[test]
fn rename_to_owned_existing_file() {
    let root = Scratch::new("rename-owned-existing");
    let boundary = root.boundary();
    let mut source = boundary
        .create_file(Path::new("source"), b"source", 0o600)
        .unwrap_or_else(|_| panic!("create source"));
    let mut destination = boundary
        .create_file(Path::new("destination"), b"old", 0o600)
        .unwrap_or_else(|_| panic!("create destination"));
    source
        .rename(destination.as_mut())
        .unwrap_or_else(|_| panic!("rename"));
    assert!(!root.0.join("source").exists());
    assert!(std::fs::read(root.0.join("destination")).expect("read destination") == b"source");
}

#[test]
fn rename_to_absent_child() {
    let root = Scratch::new("rename-absent");
    let boundary = root.boundary();
    let mut source = boundary
        .create_file(Path::new("source"), b"source", 0o600)
        .unwrap_or_else(|_| panic!("create source"));
    let mut destination = boundary
        .new_child_destination(Path::new("destination"))
        .unwrap_or_else(|_| panic!("destination"));
    #[cfg(not(target_os = "linux"))]
    let before = listing(&root.0);
    #[cfg(target_os = "linux")]
    {
        source
            .rename(destination.as_mut())
            .unwrap_or_else(|_| panic!("rename"));
        assert!(!root.0.join("source").exists());
        assert!(std::fs::read(root.0.join("destination")).expect("read destination") == b"source");
    }
    #[cfg(not(target_os = "linux"))]
    match source.rename(destination.as_mut()) {
        Ok(()) => {
            assert!(!root.0.join("source").exists());
            assert!(
                std::fs::read(root.0.join("destination")).expect("read destination") == b"source"
            );
        }
        Err(error) => {
            assert!(
                error.code == ErrorCode::Unsupported
                    && error.details.get("reason")
                        == Some(&JsonValue::String(
                            "no_replace_rename_unavailable".to_string()
                        ))
            );
            assert!(std::fs::read(root.0.join("source")).expect("read source") == b"source");
            assert!(!root.0.join("destination").exists());
            assert!(listing(&root.0) == before);
        }
    }
}

#[test]
fn rename_directory_to_absent_child() {
    let root = Scratch::new("rename-absent-directory");
    let boundary = root.boundary();
    let mut source = boundary
        .create_directory(Path::new("source"))
        .unwrap_or_else(|_| panic!("create source"));
    let mut destination = boundary
        .new_child_destination(Path::new("destination"))
        .unwrap_or_else(|_| panic!("destination"));
    #[cfg(not(target_os = "linux"))]
    let before = listing(&root.0);
    #[cfg(target_os = "linux")]
    {
        source
            .rename(destination.as_mut())
            .unwrap_or_else(|_| panic!("rename"));
        assert!(!root.0.join("source").exists());
        assert!(root.0.join("destination").is_dir());
        assert!(listing(&root.0.join("destination")).is_empty());
    }
    #[cfg(not(target_os = "linux"))]
    match source.rename(destination.as_mut()) {
        Ok(()) => {
            assert!(!root.0.join("source").exists());
            assert!(root.0.join("destination").is_dir());
            assert!(listing(&root.0.join("destination")).is_empty());
        }
        Err(error) => {
            assert!(
                error.code == ErrorCode::Unsupported
                    && error.details.get("reason")
                        == Some(&JsonValue::String(
                            "no_replace_rename_unavailable".to_string()
                        ))
            );
            assert!(root.0.join("source").is_dir());
            assert!(listing(&root.0.join("source")).is_empty());
            assert!(!root.0.join("destination").exists());
            assert!(listing(&root.0) == before);
        }
    }
}

#[test]
fn rename_refuses_foreign_destination() {
    let root = Scratch::new("rename-foreign-source");
    let other = Scratch::new("rename-foreign-destination");
    let boundary = root.boundary();
    let other_boundary = other.boundary();
    let mut source = boundary
        .create_file(Path::new("source"), b"source", 0o600)
        .unwrap_or_else(|_| panic!("create source"));
    let mut destination = other_boundary
        .new_child_destination(Path::new("destination"))
        .unwrap_or_else(|_| panic!("destination"));
    let before = listing(&root.0);
    let other_before = listing(&other.0);
    assert!(
        matches!(source.rename(destination.as_mut()), Err(ref error) if error.code == ErrorCode::Forbidden && error.details.get("reason") == Some(&JsonValue::String("EUNSAFE".to_string())))
    );
    assert!(listing(&root.0) == before);
    assert!(listing(&other.0) == other_before);
    assert!(std::fs::read(root.0.join("source")).expect("read source") == b"source");
}

#[test]
fn rename_refuses_unknown_destination() {
    struct UnknownDestination;
    impl wefton_state_ports::filesystem::RenameDestination for UnknownDestination {}
    let root = Scratch::new("rename-unknown-destination");
    let boundary = root.boundary();
    let mut source = boundary
        .create_file(Path::new("source"), b"source", 0o600)
        .unwrap_or_else(|_| panic!("create source"));
    let before = listing(&root.0);
    assert!(
        matches!(source.rename(&mut UnknownDestination), Err(ref error)
        if error.code == ErrorCode::Forbidden && error.details.get("reason") == Some(&JsonValue::String("EUNSAFE".to_string())))
    );
    assert!(listing(&root.0) == before);
    assert!(std::fs::read(root.0.join("source")).expect("read source") == b"source");
}

#[test]
fn destination_refuses_nested_path() {
    let root = Scratch::new("nested-destination");
    std::fs::create_dir(root.0.join("dir")).expect("create fixture");
    let boundary = root.boundary();
    let before = listing(&root.0);
    assert!(
        matches!(boundary.new_child_destination(Path::new("dir/child")), Err(ref error) if error.code == ErrorCode::Forbidden && error.details.get("reason") == Some(&JsonValue::String("EUNSAFE".to_string())))
    );
    assert!(listing(&root.0) == before);
    assert!(listing(&root.0.join("dir")).is_empty());
}

#[test]
fn destination_accepts_absent_child() {
    let root = Scratch::new("destination-absent-control");
    let boundary = root.boundary();
    let path = Path::new("child");
    let before = listing(&root.0);
    let destination = boundary.new_child_destination(path);
    let mut destination = destination.expect("issue absent-child destination");
    assert!(
        boundary.stat(path) == Ok(None),
        "destination was created before rename"
    );
    assert!(listing(&root.0) == before);
    let mut source = boundary
        .create_file(Path::new("source"), b"source", 0o600)
        .expect("create rename source");
    let expected = source.identity();
    let result = source.rename(destination.as_mut());
    assert_issued_rename(result, boundary.as_ref(), &root.0, path, expected);
}

#[test]
fn rename_refuses_file_destination_that_appeared() {
    let root = Scratch::new("appeared-file");
    let boundary = root.boundary();
    let mut source = boundary
        .create_file(Path::new("source"), b"source", 0o600)
        .unwrap_or_else(|_| panic!("create source"));
    let mut destination = boundary
        .new_child_destination(Path::new("destination"))
        .unwrap_or_else(|_| panic!("destination"));
    std::fs::write(root.0.join("destination"), b"existing").expect("write destination");
    let before = listing(&root.0);
    assert!(
        matches!(source.rename(destination.as_mut()), Err(ref error) if error.code == ErrorCode::Conflict && error.details.get("reason") == Some(&JsonValue::String("EEXIST".to_string())))
    );
    assert!(listing(&root.0) == before);
    assert!(std::fs::read(root.0.join("source")).expect("read source") == b"source");
    assert!(std::fs::read(root.0.join("destination")).expect("read destination") == b"existing");
}

#[test]
fn rename_refuses_empty_directory_destination_that_appeared() {
    let root = Scratch::new("appeared-empty-directory");
    let boundary = root.boundary();
    let mut source = boundary
        .create_directory(Path::new("source"))
        .unwrap_or_else(|_| panic!("create source"));
    let mut destination = boundary
        .new_child_destination(Path::new("destination"))
        .unwrap_or_else(|_| panic!("destination"));
    std::fs::create_dir(root.0.join("destination")).expect("create destination");
    let before = listing(&root.0);
    assert!(
        matches!(source.rename(destination.as_mut()), Err(ref error) if error.code == ErrorCode::Conflict && error.details.get("reason") == Some(&JsonValue::String("EEXIST".to_string())))
    );
    assert!(listing(&root.0) == before);
    assert!(root.0.join("source").is_dir() && root.0.join("destination").is_dir());
    assert!(
        listing(&root.0.join("source")).is_empty()
            && listing(&root.0.join("destination")).is_empty()
    );
}

#[test]
fn rename_refuses_nonempty_directory_destination_that_appeared() {
    let root = Scratch::new("appeared-nonempty-directory");
    let boundary = root.boundary();
    let mut source = boundary
        .create_directory(Path::new("source"))
        .unwrap_or_else(|_| panic!("create source"));
    let mut destination = boundary
        .new_child_destination(Path::new("destination"))
        .unwrap_or_else(|_| panic!("destination"));
    std::fs::create_dir(root.0.join("destination")).expect("create destination");
    std::fs::write(root.0.join("destination/file"), b"existing").expect("write fixture");
    let before = listing(&root.0);
    let children = listing(&root.0.join("destination"));
    assert!(
        matches!(source.rename(destination.as_mut()), Err(ref error) if error.code == ErrorCode::Conflict && error.details.get("reason") == Some(&JsonValue::String("EEXIST".to_string())))
    );
    assert!(listing(&root.0) == before);
    assert!(listing(&root.0.join("destination")) == children);
    assert!(root.0.join("source").is_dir());
    assert!(std::fs::read(root.0.join("destination/file")).expect("read fixture") == b"existing");
}

#[test]
fn remove_tree_removes_link_without_following() {
    if !u_c5_hs_fsb2_common::symlink_privilege_available() {
        eprintln!("SKIP symlink test without symlink privilege (os error 1314)");
        return;
    }
    let root = Scratch::new("tree-with-link");
    let outside = Scratch::new("tree-link-target");
    std::fs::write(outside.0.join("file"), b"keep").expect("write fixture");
    std::fs::create_dir(root.0.join("tree")).expect("create tree");
    let boundary = root.boundary();
    boundary
        .create_symlink(Path::new("tree/link"), &outside.0, true)
        .unwrap_or_else(|_| panic!("create link"));
    boundary
        .remove_tree(Path::new("tree"))
        .unwrap_or_else(|error| {
            let reason = match error.details.get("reason") {
                Some(JsonValue::String(reason)) => reason.as_str(),
                _ => "none",
            };
            panic!("remove tree: code {:?}, reason {}", error.code, reason)
        });
    assert!(!root.0.join("tree").exists());
    assert!(std::fs::read(outside.0.join("file")).expect("read fixture") == b"keep");
}

#[test]
fn remove_tree_expect_refuses_link_inside() {
    if !u_c5_hs_fsb2_common::symlink_privilege_available() {
        eprintln!("SKIP symlink test without symlink privilege (os error 1314)");
        return;
    }
    let root = Scratch::new("expected-tree-link");
    let outside = Scratch::new("expected-tree-outside");
    std::fs::write(outside.0.join("file"), b"keep").expect("write fixture");
    std::fs::create_dir(root.0.join("tree")).expect("create tree");
    let boundary = root.boundary();
    boundary
        .create_symlink(Path::new("tree/link"), &outside.0, true)
        .unwrap_or_else(|_| panic!("create link"));
    let expected = boundary
        .stat(Path::new("tree"))
        .expect("stat")
        .expect("identity");
    let before = listing(&root.0);
    let children = listing(&root.0.join("tree"));
    assert!(
        matches!(boundary.remove_tree_expect(Path::new("tree"), &expected), Err(ref error)
        if error.code == ErrorCode::Forbidden && error.details.get("reason") == Some(&JsonValue::String("EUNSAFE".to_string())))
    );
    assert!(listing(&root.0) == before);
    assert!(listing(&root.0.join("tree")) == children);
    assert!(std::fs::read(outside.0.join("file")).expect("read fixture") == b"keep");
}

#[test]
fn remove_tree_expect_refuses_root_link() {
    if !u_c5_hs_fsb2_common::symlink_privilege_available() {
        eprintln!("SKIP symlink test without symlink privilege (os error 1314)");
        return;
    }
    let root = Scratch::new("expected-root-link");
    let outside = Scratch::new("expected-root-link-outside");
    std::fs::write(outside.0.join("file"), b"keep").expect("write fixture");
    let boundary = root.boundary();
    boundary
        .create_symlink(Path::new("link"), &outside.0, true)
        .unwrap_or_else(|_| panic!("create link"));
    let before = listing(&root.0);
    assert!(
        matches!(boundary.remove_tree_expect(Path::new("link"), &boundary.identity()), Err(ref error)
        if error.code == ErrorCode::Forbidden && error.details.get("reason") == Some(&JsonValue::String("EUNSAFE".to_string())))
    );
    assert!(listing(&root.0) == before);
    assert!(std::fs::read(outside.0.join("file")).expect("read fixture") == b"keep");
}

#[test]
fn create_boundary_creates_missing_components() {
    let root = Scratch::new("create-boundary");
    let created = create_filesystem_boundary(&root.0.join("one/two"))
        .unwrap_or_else(|_| panic!("create boundary"));
    let boundary = root.boundary();
    let one = boundary
        .stat(Path::new("one"))
        .expect("stat first component")
        .expect("first component identity");
    let two = boundary
        .stat(Path::new("one/two"))
        .expect("stat second component")
        .expect("second component identity");
    let mut expected = vec![(root.0.join("one"), one), (root.0.join("one/two"), two)];
    expected.sort_by(|a, b| a.0.cmp(&b.0));
    let mut actual = created.created.clone();
    actual.sort_by(|a, b| a.0.cmp(&b.0));
    assert!(actual == expected, "created directory records differ");
    assert!(root.0.join("one/two").is_dir());
    assert!(
        created.boundary.identity().kind == wefton_state_ports::filesystem::EntryKind::Directory
    );
}

#[test]
fn cleanup_boundary_removes_only_created_directories() {
    let root = Scratch::new("cleanup-boundary");
    std::fs::write(root.0.join("keep"), b"keep").expect("write fixture");
    let created = create_filesystem_boundary(&root.0.join("one/two"))
        .unwrap_or_else(|_| panic!("create boundary"));
    cleanup_created_boundary(created).unwrap_or_else(|_| panic!("cleanup"));
    assert!(!root.0.join("one").exists());
    assert!(std::fs::read(root.0.join("keep")).expect("read fixture") == b"keep");
}

#[test]
fn cleanup_boundary_keeps_added_child() {
    let root = Scratch::new("cleanup-with-child");
    let created = create_filesystem_boundary(&root.0.join("one/two"))
        .unwrap_or_else(|_| panic!("create boundary"));
    std::fs::write(root.0.join("one/two/file"), b"keep").expect("write fixture");
    let before = listing(&root.0);
    let children = listing(&root.0.join("one/two"));
    cleanup_created_boundary(created).unwrap_or_else(|_| panic!("cleanup"));
    assert!(listing(&root.0) == before);
    assert!(listing(&root.0.join("one/two")) == children);
    assert!(std::fs::read(root.0.join("one/two/file")).expect("read fixture") == b"keep");
}

#[test]
fn cleanup_boundary_keeps_replacement() {
    let root = Scratch::new("cleanup-replacement");
    let created = create_filesystem_boundary(&root.0.join("tree"))
        .unwrap_or_else(|_| panic!("create boundary"));
    std::fs::rename(root.0.join("tree"), root.0.join("original")).expect("move original");
    std::fs::create_dir(root.0.join("tree")).expect("replacement");
    std::fs::write(root.0.join("tree/file"), b"replacement").expect("fixture");
    let before = listing(&root.0);
    cleanup_created_boundary(created).unwrap_or_else(|_| panic!("cleanup"));
    assert!(listing(&root.0) == before);
    assert!(root.0.join("original").is_dir());
    assert!(std::fs::read(root.0.join("tree/file")).expect("read fixture") == b"replacement");
}

#[test]
fn edge_create_boundary_empty() {
    let result = create_filesystem_boundary(Path::new(""));
    assert!(
        matches!(result, Err(ref error) if error.code == ErrorCode::Forbidden
        && error.details.get("reason") == Some(&JsonValue::String("EUNSAFE".to_string())))
    );
}

#[test]
fn edge_create_boundary_whitespace_component() {
    let root = Scratch::new("boundary-whitespace");
    let before = listing(&root.0);
    let result = create_filesystem_boundary(&root.0.join(" "));
    #[cfg(windows)]
    assert!(
        matches!(result, Err(ref error) if error.code == ErrorCode::Forbidden
        && error.details.get("reason") == Some(&JsonValue::String("EUNSAFE".to_string())))
    );
    #[cfg(windows)]
    assert!(listing(&root.0) == before);
    #[cfg(not(windows))]
    {
        let created = result.unwrap_or_else(|_| panic!("create boundary"));
        assert!(root.0.join(" ").is_dir());
        cleanup_created_boundary(created).unwrap_or_else(|_| panic!("cleanup"));
        assert!(listing(&root.0) == before);
    }
}

#[test]
fn edge_create_boundary_unicode() {
    let root = Scratch::new("boundary-unicode");
    let created =
        create_filesystem_boundary(&root.0.join("é")).unwrap_or_else(|_| panic!("create boundary"));
    assert!(root.0.join("é").is_dir());
    cleanup_created_boundary(created).unwrap_or_else(|_| panic!("cleanup"));
    assert!(listing(&root.0).is_empty());
}

#[test]
fn edge_create_boundary_missing() {
    let root = Scratch::new("boundary-missing");
    let created = create_filesystem_boundary(&root.0.join("missing"))
        .unwrap_or_else(|_| panic!("create boundary"));
    assert!(root.0.join("missing").is_dir());
    cleanup_created_boundary(created).unwrap_or_else(|_| panic!("cleanup"));
    assert!(listing(&root.0).is_empty());
}

#[test]
fn create_file_empty_bytes() {
    let root = Scratch::new("create-empty-bytes");
    let boundary = root.boundary();
    let _entry = boundary
        .create_file(Path::new("file"), b"", 0o600)
        .unwrap_or_else(|_| panic!("create"));
    assert!(std::fs::read(root.0.join("file")).expect("read").is_empty());
}

#[test]
fn create_file_repeated_bytes() {
    let root = Scratch::new("create-repeat-bytes");
    let boundary = root.boundary();
    let _entry = boundary
        .create_file(Path::new("file"), b"aaa", 0o600)
        .unwrap_or_else(|_| panic!("create"));
    assert!(std::fs::read(root.0.join("file")).expect("read") == b"aaa");
}

#[test]
fn create_file_valid_bytes() {
    let root = Scratch::new("create-valid-bytes");
    let boundary = root.boundary();
    let _entry = boundary
        .create_file(Path::new("file"), b"abc", 0o600)
        .unwrap_or_else(|_| panic!("create"));
    assert!(std::fs::read(root.0.join("file")).expect("read") == b"abc");
}

#[test]
fn write_empty_bytes() {
    let root = Scratch::new("write-empty-bytes");
    let boundary = root.boundary();
    let mut entry = boundary
        .create_file(Path::new("file"), b"keep", 0o600)
        .unwrap_or_else(|_| panic!("create"));
    entry.write(b"", 0o600).unwrap_or_else(|_| panic!("write"));
    assert!(std::fs::read(root.0.join("file")).expect("read").is_empty());
}

#[test]
fn write_repeated_bytes() {
    let root = Scratch::new("write-repeat-bytes");
    let boundary = root.boundary();
    let mut entry = boundary
        .create_file(Path::new("file"), b"keep", 0o600)
        .unwrap_or_else(|_| panic!("create"));
    entry
        .write(b"aaa", 0o600)
        .unwrap_or_else(|_| panic!("write"));
    assert!(std::fs::read(root.0.join("file")).expect("read") == b"aaa");
}

#[test]
fn write_valid_bytes() {
    let root = Scratch::new("write-valid-bytes");
    let boundary = root.boundary();
    let mut entry = boundary
        .create_file(Path::new("file"), b"keep", 0o600)
        .unwrap_or_else(|_| panic!("create"));
    entry
        .write(b"abc", 0o600)
        .unwrap_or_else(|_| panic!("write"));
    assert!(std::fs::read(root.0.join("file")).expect("read") == b"abc");
}

#[test]
fn create_symlink_empty_target_refused() {
    let root = Scratch::new("symlink-empty-target");
    let boundary = root.boundary();
    let before = listing(&root.0);
    assert!(
        matches!(boundary.create_symlink(Path::new("link"), Path::new(""), false), Err(ref error)
        if error.code == ErrorCode::Forbidden && error.details.get("reason") == Some(&JsonValue::String("EUNSAFE".to_string())))
    );
    assert!(listing(&root.0) == before);
}

#[test]
fn create_symlink_whitespace_target() {
    let root = Scratch::new("symlink-whitespace-target");
    let boundary = root.boundary();
    let result = boundary.create_symlink(Path::new("link"), Path::new(" "), false);
    if !file_link_created(result, &root.0.join("link")) {
        return;
    }
    assert!(std::fs::read_link(root.0.join("link")).expect("read link") == Path::new(" "));
}

#[test]
fn create_symlink_missing_target() {
    let root = Scratch::new("symlink-missing-target");
    let boundary = root.boundary();
    let result = boundary.create_symlink(Path::new("link"), Path::new("missing"), false);
    if !file_link_created(result, &root.0.join("link")) {
        return;
    }
    assert!(std::fs::read_link(root.0.join("link")).expect("read link") == Path::new("missing"));
}

#[test]
fn create_symlink_unicode_target() {
    let root = Scratch::new("symlink-unicode-target");
    let boundary = root.boundary();
    let result = boundary.create_symlink(Path::new("link"), Path::new("é"), false);
    if !file_link_created(result, &root.0.join("link")) {
        return;
    }
    assert!(std::fs::read_link(root.0.join("link")).expect("read link") == Path::new("é"));
}

#[test]
fn create_symlink_regular_target() {
    let root = Scratch::new("symlink-regular-target");
    std::fs::write(root.0.join("target"), b"keep").expect("fixture");
    let boundary = root.boundary();
    let result = boundary.create_symlink(Path::new("link"), Path::new("target"), false);
    if !file_link_created(result, &root.0.join("link")) {
        return;
    }
    assert!(std::fs::read(root.0.join("link")).expect("read") == b"keep");
}

#[test]
fn create_directory_symlink() {
    let root = Scratch::new("symlink-directory-target");
    std::fs::create_dir(root.0.join("target")).expect("fixture");
    let boundary = root.boundary();
    boundary
        .create_symlink(Path::new("link"), Path::new("target"), true)
        .unwrap_or_else(|_| panic!("create"));
    assert!(root.0.join("link").is_dir());
}

#[test]
fn create_file_symlink() {
    let root = Scratch::new("symlink-file-target");
    std::fs::write(root.0.join("target"), b"keep").expect("fixture");
    let boundary = root.boundary();
    let result = boundary.create_symlink(Path::new("link"), Path::new("target"), false);
    if !file_link_created(result, &root.0.join("link")) {
        return;
    }
    assert!(std::fs::read(root.0.join("link")).expect("read") == b"keep");
}

#[test]
fn create_file_zero_permissions() {
    let root = Scratch::new("create-zero-permissions");
    let boundary = root.boundary();
    let _entry = boundary
        .create_file(Path::new("file"), b"keep", 0)
        .unwrap_or_else(|_| panic!("create"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(root.0.join("file"))
                .expect("metadata")
                .permissions()
                .mode()
                & 0o777,
            0
        );
    }
    #[cfg(windows)]
    assert!(std::fs::read(root.0.join("file")).expect("read") == b"keep");
}

#[test]
fn create_file_regular_permissions() {
    let root = Scratch::new("create-regular-permissions");
    let boundary = root.boundary();
    let _entry = boundary
        .create_file(Path::new("file"), b"keep", 0o600)
        .unwrap_or_else(|_| panic!("create"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(root.0.join("file"))
                .expect("metadata")
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
    #[cfg(windows)]
    assert!(std::fs::read(root.0.join("file")).expect("read") == b"keep");
}

#[test]
fn write_zero_permissions() {
    let root = Scratch::new("write-zero-permissions");
    let boundary = root.boundary();
    let mut entry = boundary
        .create_file(Path::new("file"), b"old", 0o600)
        .unwrap_or_else(|_| panic!("create"));
    entry.write(b"keep", 0).unwrap_or_else(|_| panic!("write"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(root.0.join("file"))
                .expect("metadata")
                .permissions()
                .mode()
                & 0o777,
            0
        );
    }
    #[cfg(windows)]
    assert!(std::fs::read(root.0.join("file")).expect("read") == b"keep");
}

#[test]
fn write_regular_permissions() {
    let root = Scratch::new("write-regular-permissions");
    let boundary = root.boundary();
    let mut entry = boundary
        .create_file(Path::new("file"), b"old", 0o644)
        .unwrap_or_else(|_| panic!("create"));
    entry
        .write(b"keep", 0o600)
        .unwrap_or_else(|_| panic!("write"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(root.0.join("file"))
                .expect("metadata")
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
    assert!(std::fs::read(root.0.join("file")).expect("read") == b"keep");
}

#[test]
fn edge_acquire_owned_empty_relative() {
    let root = Scratch::new("acquire-empty-relative");
    let boundary = root.boundary();
    let before = listing(&root.0);
    assert!(
        matches!(boundary.acquire_owned(Path::new(""), &boundary.identity(), "label"), Err(ref error)
        if error.code == ErrorCode::Forbidden && error.details.get("reason") == Some(&JsonValue::String("EUNSAFE".to_string())))
    );
    assert!(listing(&root.0) == before);
}

#[test]
fn edge_acquire_owned_whitespace_relative() {
    let root = Scratch::new("acquire-whitespace-relative");
    #[cfg(not(windows))]
    std::fs::write(root.0.join(" "), b"keep").expect("fixture");
    let boundary = root.boundary();
    #[cfg(not(windows))]
    let expected = boundary
        .stat(Path::new(" "))
        .expect("stat")
        .expect("identity");
    #[cfg(windows)]
    let expected = boundary.identity();
    let before = listing(&root.0);
    let result = boundary.acquire_owned(Path::new(" "), &expected, "label");
    #[cfg(windows)]
    assert!(
        matches!(result, Err(ref error) if error.code == ErrorCode::Forbidden
        && error.details.get("reason") == Some(&JsonValue::String("EUNSAFE".to_string())))
    );
    #[cfg(not(windows))]
    let entry = result.expect("acquire owned whitespace entry");
    #[cfg(not(windows))]
    assert_eq!(entry.identity(), expected);
    assert!(listing(&root.0) == before);
}

#[test]
fn edge_acquire_owned_missing_relative() {
    let root = Scratch::new("acquire-missing-relative");
    let boundary = root.boundary();
    let before = listing(&root.0);
    assert!(
        matches!(boundary.acquire_owned(Path::new("missing"), &boundary.identity(), "label"), Err(ref error)
        if error.code == ErrorCode::NotFound)
    );
    assert!(listing(&root.0) == before);
}

#[test]
fn owned_entry_identity_matches_filesystem() {
    let root = Scratch::new("owned-identity");
    let boundary = root.boundary();
    let entry = boundary
        .create_file(Path::new("file"), b"keep", 0o600)
        .unwrap_or_else(|_| panic!("create"));
    let expected = checked_path(&root.0.join("file"), false)
        .unwrap_or_else(|_| panic!("identity"))
        .identity()
        .expect("identity");
    assert!(entry.identity() == expected);
}

#[test]
fn remove_tree_expect_refuses_swapped_root() {
    let root = Scratch::new("expected-tree-swap");
    std::fs::create_dir(root.0.join("tree")).expect("fixture");
    std::fs::write(root.0.join("tree/file"), b"original").expect("fixture");
    let boundary = root.boundary();
    let expected = boundary
        .stat(Path::new("tree"))
        .expect("stat")
        .expect("identity");
    std::fs::rename(root.0.join("tree"), root.0.join("original")).expect("move original");
    std::fs::create_dir(root.0.join("tree")).expect("replacement");
    std::fs::write(root.0.join("tree/file"), b"replacement").expect("replacement");
    let before = listing(&root.0);
    let replacement = listing(&root.0.join("tree"));
    assert!(
        matches!(boundary.remove_tree_expect(Path::new("tree"), &expected), Err(ref error)
        if error.code == ErrorCode::Forbidden && error.details.get("reason") == Some(&JsonValue::String("entry_identity_mismatch".to_string())))
    );
    assert!(listing(&root.0) == before);
    assert!(listing(&root.0.join("tree")) == replacement);
    assert!(std::fs::read(root.0.join("tree/file")).expect("replacement") == b"replacement");
    assert!(std::fs::read(root.0.join("original/file")).expect("original") == b"original");
}

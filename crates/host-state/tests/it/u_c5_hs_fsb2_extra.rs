//! ACCEPTANCE:

use crate::u_c5_hs_fsb2_common;

use crate::link_fixture::file_link_created;
#[cfg(windows)]
use crate::link_fixture::security_redirect;
use std::path::Path;
use u_c5_hs_fsb2_common::{Scratch, assert_issued_rename, listing};
use wefton_foundation::core_error::{ErrorCode, JsonValue};

#[test]
fn edge_create_symlink_empty() {
    let root = Scratch::new("edge-create_symlink-empty");
    let boundary = root.boundary();
    let path = Path::new("");
    let before = listing(&root.0);
    let result = boundary.create_symlink(path, Path::new("target"), false);
    assert!(
        matches!(result, Err(ref error) if error.code == ErrorCode::Forbidden && error.details.get("reason") == Some(&JsonValue::String("EUNSAFE".to_string())))
    );
    assert!(listing(&root.0) == before);
}

#[test]
fn edge_create_symlink_whitespace() {
    let root = Scratch::new("edge-create_symlink-whitespace");
    let boundary = root.boundary();
    let path = Path::new(" ");
    #[cfg(windows)]
    let before = listing(&root.0);
    let result = boundary.create_symlink(path, Path::new("target"), false);
    #[cfg(windows)]
    assert!(
        matches!(result, Err(ref error) if error.code == ErrorCode::Forbidden && error.details.get("reason") == Some(&JsonValue::String("EUNSAFE".to_string())))
    );
    #[cfg(windows)]
    assert!(listing(&root.0) == before);
    #[cfg(not(windows))]
    assert_eq!(result, Ok(()));
    #[cfg(not(windows))]
    assert!(std::fs::read_link(root.0.join(path)).expect("read link") == Path::new("target"));
}

#[test]
fn edge_create_symlink_missing() {
    if !u_c5_hs_fsb2_common::symlink_privilege_available() {
        eprintln!("SKIP symlink test without symlink privilege (os error 1314)");
        return;
    }
    let root = Scratch::new("edge-create_symlink-missing");
    let boundary = root.boundary();
    let path = Path::new("missing");
    let result = boundary.create_symlink(path, Path::new("target"), false);
    if !crate::link_fixture::file_link_created(result, &root.0.join(path)) {
        return;
    }
    assert!(std::fs::read_link(root.0.join(path)).expect("read link") == Path::new("target"));
}

#[test]
fn edge_create_symlink_unicode() {
    if !u_c5_hs_fsb2_common::symlink_privilege_available() {
        eprintln!("SKIP symlink test without symlink privilege (os error 1314)");
        return;
    }
    let root = Scratch::new("edge-create_symlink-unicode");
    let boundary = root.boundary();
    let path = Path::new("é");
    let result = boundary.create_symlink(path, Path::new("target"), false);
    if !crate::link_fixture::file_link_created(result, &root.0.join(path)) {
        return;
    }
    assert!(std::fs::read_link(root.0.join(path)).expect("read link") == Path::new("target"));
}

#[test]
fn edge_remove_link_empty() {
    let root = Scratch::new("edge-remove_link-empty");
    let boundary = root.boundary();
    let path = Path::new("");
    let before = listing(&root.0);
    let result = boundary.remove_link(path);
    assert!(
        matches!(result, Err(ref error) if error.code == ErrorCode::Forbidden && error.details.get("reason") == Some(&JsonValue::String("EUNSAFE".to_string())))
    );
    assert!(listing(&root.0) == before);
}

#[test]
fn edge_remove_link_whitespace() {
    let root = Scratch::new("edge-remove_link-whitespace");
    let boundary = root.boundary();
    let path = Path::new(" ");
    #[cfg(not(windows))]
    boundary
        .create_symlink(path, Path::new("target"), false)
        .unwrap_or_else(|_| panic!("fixture"));
    #[cfg(not(windows))]
    assert!(
        std::fs::symlink_metadata(root.0.join(path))
            .expect("link metadata")
            .file_type()
            .is_symlink()
    );
    #[cfg(windows)]
    let before = listing(&root.0);
    let result = boundary.remove_link(path);
    #[cfg(windows)]
    assert!(
        matches!(result, Err(ref error) if error.code == ErrorCode::Forbidden && error.details.get("reason") == Some(&JsonValue::String("EUNSAFE".to_string())))
    );
    #[cfg(windows)]
    assert!(listing(&root.0) == before);
    #[cfg(not(windows))]
    assert_eq!(result, Ok(()));
    #[cfg(not(windows))]
    assert!(
        matches!(std::fs::symlink_metadata(root.0.join(path)), Err(ref error) if error.kind() == std::io::ErrorKind::NotFound),
        "link still present"
    );
}

#[test]
fn edge_remove_link_missing() {
    let root = Scratch::new("edge-remove_link-missing");
    let boundary = root.boundary();
    let path = Path::new("missing");
    let before = listing(&root.0);
    let result = boundary.remove_link(path);
    assert!(matches!(result, Err(ref error) if error.code == ErrorCode::NotFound));
    assert!(listing(&root.0) == before);
}

#[test]
fn edge_remove_link_unicode() {
    if !u_c5_hs_fsb2_common::symlink_privilege_available() {
        eprintln!("SKIP symlink test without symlink privilege (os error 1314)");
        return;
    }
    let root = Scratch::new("edge-remove_link-unicode");
    let boundary = root.boundary();
    let path = Path::new("é");
    #[cfg(windows)]
    {
        std::fs::create_dir(root.0.join("target")).expect("directory target");
        crate::link_fixture::security_redirect(&root.0.join("target"), &root.0.join(path))
            .expect("junction fixture");
    }
    #[cfg(unix)]
    boundary
        .create_symlink(path, Path::new("target"), false)
        .unwrap_or_else(|_| panic!("fixture"));
    assert!(wefton_host_state::fs_boundary::is_link(
        &std::fs::symlink_metadata(root.0.join(path)).expect("link metadata")
    ));
    let result = boundary.remove_link(path);
    assert_eq!(result, Ok(()));
    assert!(
        matches!(std::fs::symlink_metadata(root.0.join(path)), Err(ref error) if error.kind() == std::io::ErrorKind::NotFound),
        "link still present"
    );
}

#[test]
fn edge_new_child_destination_empty() {
    let root = Scratch::new("edge-new_child_destination-empty");
    let boundary = root.boundary();
    let path = Path::new("");
    let before = listing(&root.0);
    let result = boundary.new_child_destination(path);
    assert!(
        matches!(result, Err(ref error) if error.code == ErrorCode::Forbidden && error.details.get("reason") == Some(&JsonValue::String("EUNSAFE".to_string())))
    );
    assert!(listing(&root.0) == before);
}

#[test]
fn edge_new_child_destination_whitespace() {
    let root = Scratch::new("edge-new_child_destination-whitespace");
    let boundary = root.boundary();
    let path = Path::new(" ");
    let before = listing(&root.0);
    let result = boundary.new_child_destination(path);
    #[cfg(windows)]
    assert!(
        matches!(result, Err(ref error) if error.code == ErrorCode::Forbidden && error.details.get("reason") == Some(&JsonValue::String("EUNSAFE".to_string())))
    );
    #[cfg(windows)]
    assert!(listing(&root.0) == before);
    #[cfg(not(windows))]
    {
        let mut destination = result.expect("issue absent-child destination");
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
}

#[test]
fn edge_new_child_destination_missing() {
    let root = Scratch::new("edge-new_child_destination-missing");
    let boundary = root.boundary();
    let path = Path::new("missing");
    let before = listing(&root.0);
    let result = boundary.new_child_destination(path);
    let mut destination = result.expect("issue absent-child destination");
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
fn edge_new_child_destination_unicode() {
    let root = Scratch::new("edge-new_child_destination-unicode");
    let boundary = root.boundary();
    let path = Path::new("é");
    let before = listing(&root.0);
    let result = boundary.new_child_destination(path);
    let mut destination = result.expect("issue absent-child destination");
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
fn edge_remove_tree_empty() {
    let root = Scratch::new("edge-remove_tree-empty");
    let boundary = root.boundary();
    let path = Path::new("");
    let before = listing(&root.0);
    let result = boundary.remove_tree(path);
    assert!(
        matches!(result, Err(ref error) if error.code == ErrorCode::Forbidden && error.details.get("reason") == Some(&JsonValue::String("EUNSAFE".to_string())))
    );
    assert!(listing(&root.0) == before);
}

#[test]
fn edge_remove_tree_whitespace() {
    let root = Scratch::new("edge-remove_tree-whitespace");
    let boundary = root.boundary();
    let path = Path::new(" ");
    #[cfg(not(windows))]
    std::fs::create_dir(root.0.join(path)).expect("fixture");
    #[cfg(windows)]
    let before = listing(&root.0);
    let result = boundary.remove_tree(path);
    #[cfg(windows)]
    assert!(
        matches!(result, Err(ref error) if error.code == ErrorCode::Forbidden && error.details.get("reason") == Some(&JsonValue::String("EUNSAFE".to_string())))
    );
    #[cfg(windows)]
    assert!(listing(&root.0) == before);
    #[cfg(not(windows))]
    assert_eq!(result, Ok(()));
    #[cfg(not(windows))]
    assert!(!root.0.join(path).exists());
}

#[test]
fn edge_remove_tree_missing() {
    let root = Scratch::new("edge-remove_tree-missing");
    let boundary = root.boundary();
    let path = Path::new("missing");
    let before = listing(&root.0);
    let result = boundary.remove_tree(path);
    assert!(matches!(result, Err(ref error) if error.code == ErrorCode::NotFound));
    assert!(listing(&root.0) == before);
}

#[test]
fn edge_remove_tree_unicode() {
    let root = Scratch::new("edge-remove_tree-unicode");
    let boundary = root.boundary();
    let path = Path::new("é");
    std::fs::create_dir(root.0.join(path)).expect("fixture");
    let result = boundary.remove_tree(path);
    assert_eq!(result, Ok(()));
    assert!(!root.0.join(path).exists());
}

#[test]
fn owned_entry_sync_flushes_a_renamed_file_and_refuses_a_directory() {
    let root = Scratch::new("owned-sync");
    let boundary = root.boundary();
    let mut file = boundary
        .create_file(Path::new(".tmp"), b"durable", 0o600)
        .unwrap_or_else(|_| panic!("create file"));
    file.sync().unwrap_or_else(|_| panic!("sync before rename"));
    #[cfg(target_os = "linux")]
    {
        let mut destination = boundary
            .new_child_destination(Path::new("final"))
            .unwrap_or_else(|_| panic!("destination"));
        file.rename(destination.as_mut())
            .unwrap_or_else(|_| panic!("rename"));
        file.sync().unwrap_or_else(|_| panic!("sync after rename"));
        assert!(std::fs::read(root.0.join("final")).expect("read final") == b"durable");
    }
    let mut directory = boundary
        .create_directory(Path::new("dir"))
        .unwrap_or_else(|_| panic!("create directory"));
    assert!(matches!(directory.sync(), Err(ref error) if error.code == ErrorCode::Forbidden));
}

#[test]
fn read_link_returns_relative_target_without_following() {
    let root = Scratch::new("read-link");
    std::fs::write(root.0.join("target"), b"keep").expect("write fixture");
    let boundary = root.boundary();
    let result = boundary.create_symlink(Path::new("link"), Path::new("target"), false);
    if !file_link_created(result, &root.0.join("link")) {
        return;
    }
    let before = listing(&root.0);
    assert!(matches!(
        boundary.read_link(Path::new("link")),
        Ok(Some(ref target)) if target == Path::new("target")
    ));
    assert!(listing(&root.0) == before);
    assert!(std::fs::read(root.0.join("target")).expect("read fixture") == b"keep");
}

#[test]
fn create_symlink_preserves_relative_target() {
    let root = Scratch::new("create-link");
    std::fs::write(root.0.join("target"), b"keep").expect("write fixture");
    let boundary = root.boundary();
    let result = boundary.create_symlink(Path::new("link"), Path::new("target"), false);
    if !file_link_created(result, &root.0.join("link")) {
        return;
    }
    assert!(std::fs::read_link(root.0.join("link")).expect("read link") == Path::new("target"));
    assert!(std::fs::read(root.0.join("target")).expect("read fixture") == b"keep");
}

#[test]
fn create_symlink_refuses_existing_leaf() {
    let root = Scratch::new("create-link-existing");
    std::fs::write(root.0.join("link"), b"keep").expect("write fixture");
    let boundary = root.boundary();
    let before = listing(&root.0);
    assert!(
        matches!(boundary.create_symlink(Path::new("link"), Path::new("target"), false), Err(ref error)
        if error.code == ErrorCode::Conflict
        && error.details.get("reason") == Some(&JsonValue::String("EEXIST".to_string())))
    );
    assert!(listing(&root.0) == before);
    assert!(std::fs::read(root.0.join("link")).expect("read fixture") == b"keep");
}

#[test]
fn create_symlink_refuses_existing_symlink_as_conflict() {
    let root = Scratch::new("create-link-existing-link");
    std::fs::write(root.0.join("target"), b"keep").expect("write fixture");
    let boundary = root.boundary();
    #[cfg(windows)]
    {
        std::fs::create_dir(root.0.join("directory")).expect("directory target");
        security_redirect(&root.0.join("directory"), &root.0.join("link"))
            .expect("junction fixture");
    }
    #[cfg(unix)]
    boundary
        .create_symlink(Path::new("link"), Path::new("target"), false)
        .unwrap_or_else(|_| panic!("create link"));
    let before = listing(&root.0);
    assert!(
        matches!(boundary.create_symlink(Path::new("link"), Path::new("other"), false), Err(ref error)
        if error.code == ErrorCode::Conflict
        && error.details.get("reason") == Some(&JsonValue::String("EEXIST".to_string())))
    );
    assert!(listing(&root.0) == before);
    #[cfg(unix)]
    assert!(std::fs::read_link(root.0.join("link")).expect("read link") == Path::new("target"));
    #[cfg(windows)]
    assert_eq!(
        std::fs::canonicalize(root.0.join("link")).expect("resolve junction"),
        std::fs::canonicalize(root.0.join("directory")).expect("resolve directory")
    );
    assert!(std::fs::read(root.0.join("target")).expect("read fixture") == b"keep");
}

#[test]
fn remove_link_keeps_target() {
    let root = Scratch::new("remove-link");
    std::fs::write(root.0.join("target"), b"keep").expect("write fixture");
    let boundary = root.boundary();
    #[cfg(windows)]
    {
        std::fs::create_dir(root.0.join("directory")).expect("directory target");
        security_redirect(&root.0.join("directory"), &root.0.join("link"))
            .expect("junction fixture");
    }
    #[cfg(unix)]
    boundary
        .create_symlink(Path::new("link"), Path::new("target"), false)
        .unwrap_or_else(|_| panic!("create link"));
    boundary
        .remove_link(Path::new("link"))
        .unwrap_or_else(|_| panic!("remove link"));
    assert!(
        matches!(std::fs::symlink_metadata(root.0.join("link")), Err(ref error) if error.kind() == std::io::ErrorKind::NotFound),
        "link still present"
    );
    assert!(std::fs::read(root.0.join("target")).expect("read fixture") == b"keep");
    #[cfg(windows)]
    assert!(root.0.join("directory").is_dir());
}

#[test]
fn remove_link_refuses_regular_file() {
    let root = Scratch::new("remove-not-link");
    std::fs::write(root.0.join("file"), b"keep").expect("write fixture");
    let boundary = root.boundary();
    let before = listing(&root.0);
    assert!(
        matches!(boundary.remove_link(Path::new("file")), Err(ref error)
        if error.code == ErrorCode::Forbidden
        && error.details.get("reason") == Some(&JsonValue::String("EUNSAFE".to_string())))
    );
    assert!(listing(&root.0) == before);
    assert!(std::fs::read(root.0.join("file")).expect("read fixture") == b"keep");
}

#[cfg(windows)]
#[test]
fn windows_relative_link_uses_backslashes() {
    let root = Scratch::new("windows-relative-link");
    std::fs::create_dir(root.0.join("dir")).expect("create directory");
    std::fs::write(root.0.join("dir/file"), b"keep").expect("write fixture");
    let boundary = root.boundary();
    let result = boundary.create_symlink(Path::new("link"), Path::new("dir/file"), false);
    if !file_link_created(result, &root.0.join("link")) {
        return;
    }
    assert!(std::fs::read_link(root.0.join("link")).expect("read link") == Path::new(r"dir\file"));
    assert!(std::fs::read(root.0.join("link")).expect("follow link") == b"keep");
}

#[cfg(windows)]
#[test]
fn windows_remove_directory_link_keeps_target() {
    let root = Scratch::new("windows-directory-link");
    std::fs::create_dir(root.0.join("target")).expect("create directory");
    std::fs::write(root.0.join("target/file"), b"keep").expect("write fixture");
    security_redirect(&root.0.join("target"), &root.0.join("link")).expect("create directory link");
    let boundary = root.boundary();
    let target = boundary
        .read_link(Path::new("link"))
        .expect("read link")
        .expect("junction target");
    assert_eq!(
        std::fs::canonicalize(target).expect("resolve junction target"),
        std::fs::canonicalize(root.0.join("target")).expect("resolve expected target")
    );
    boundary
        .remove_link(Path::new("link"))
        .unwrap_or_else(|_| panic!("remove link"));
    assert!(
        matches!(std::fs::symlink_metadata(root.0.join("link")), Err(ref error) if error.kind() == std::io::ErrorKind::NotFound),
        "link still present"
    );
    assert!(std::fs::read(root.0.join("target/file")).expect("read fixture") == b"keep");
}

#[test]
fn file_copy_policy_keeps_a_snapshot_when_symlinks_are_unavailable() {
    use wefton_host_state::fs_boundary::{
        CreatedLink, FileFallback, LinkKind, create_link, is_link,
    };

    let root = Scratch::new("file-link-copy");
    let target = root.0.join("target");
    let link = root.0.join("link");
    std::fs::write(&target, b"original").expect("source fixture");
    let result = create_link(
        Path::new("target"),
        &link,
        LinkKind::File(FileFallback::Copy),
    )
    .expect("create with explicit copy policy");
    std::fs::write(&target, b"changed").expect("change source");
    let metadata = link.symlink_metadata().expect("destination metadata");
    match result {
        CreatedLink::Symlink => {
            assert!(is_link(&metadata));
            assert_eq!(std::fs::read(&link).expect("follow symlink"), b"changed");
        }
        #[cfg(windows)]
        CreatedLink::Copy { sha256 } => {
            assert!(metadata.is_file() && !is_link(&metadata));
            assert_eq!(
                sha256,
                "0682c5f2076f099c34cfdd15a9e063849ed437a49677e6fcc5b4198c76575be5"
            );
            assert_eq!(std::fs::read(&link).expect("read snapshot"), b"original");
        }
        #[cfg(windows)]
        CreatedLink::Junction => panic!("file policy returned a junction"),
    }
}

use std::path::{Path, PathBuf};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_host_state::fs_boundary::{
    HostFilesystemAdapter, acquire_filesystem_boundary, filesystem_boundary_available,
    host_filesystem_adapter,
};
use wefton_host_state::fs_identity::checked_path;
use wefton_state_ports::filesystem::{
    AcquisitionRequest, FilesystemBoundary, FilesystemPort, LeaseOptions, PinnedEntry,
};

struct Scratch(PathBuf);
impl Scratch {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("wefton-fsb1-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create fixture");
        Self(path)
    }
    fn adapter(&self) -> HostFilesystemAdapter {
        let root = self.0.canonicalize().expect("absolute fixture root");
        host_filesystem_adapter(&root).expect("bind fixture data root")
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
fn listing(path: &Path) -> Vec<std::ffi::OsString> {
    let mut names: Vec<_> = std::fs::read_dir(path)
        .expect("list fixture")
        .map(|e| e.expect("entry").file_name())
        .collect();
    names.sort();
    names
}
#[test]
fn acquire_matching_identity() {
    let root = Scratch::new("acquire");
    let request = root.request();
    let direct = acquire_filesystem_boundary(&request).unwrap_or_else(|_| panic!("direct acquire"));
    let via_adapter = root
        .adapter()
        .acquire(&request)
        .unwrap_or_else(|_| panic!("adapter acquire"));
    assert!(direct.identity() == request.authorized_identity);
    assert!(via_adapter.identity() == request.authorized_identity);
}
#[test]
fn acquire_wrong_identity_refused() {
    let root = Scratch::new("wrong-root");
    let other = Scratch::new("wrong-other");
    let mut request = root.request();
    request.authorized_identity = other.request().authorized_identity;
    assert!(
        matches!(acquire_filesystem_boundary(&request), Err(ref error) if error.code == ErrorCode::Forbidden && is_unsafe(error))
    );
}
#[test]
fn invalid_relative_names_refused() {
    let root = Scratch::new("invalid");
    let boundary = root.boundary();
    std::fs::write(root.0.join("safe"), b"data").expect("write fixture");
    let before = listing(&root.0);
    for input in ["/absolute", "a\0b", "a//b", "./a", "a/../b", "a/"] {
        assert!(
            matches!(boundary.stat(Path::new(input)), Err(ref error) if error.code == ErrorCode::Forbidden && is_unsafe(error)),
            "invalid path must be refused"
        );
        assert!(listing(&root.0) == before, "fixture listing changed");
    }
    // `:` and `\` are separators or stream syntax on Windows only; on Linux
    // they are ordinary file-name characters a review copy holds as they are.
    #[cfg(windows)]
    for input in ["a\\\\b", "a:b"] {
        assert!(
            matches!(boundary.stat(Path::new(input)), Err(ref error) if error.code == ErrorCode::Forbidden && is_unsafe(error)),
            "invalid path must be refused"
        );
        assert!(listing(&root.0) == before, "fixture listing changed");
    }
}

#[cfg(not(windows))]
#[test]
fn colon_and_backslash_names_round_trip_on_linux() {
    let root = Scratch::new("odd-names");
    std::fs::write(root.0.join("stamped:12:30.txt"), b"colon").expect("write fixture");
    std::fs::write(root.0.join("back\\slash.txt"), b"backslash").expect("write fixture");
    let boundary = root.boundary();
    assert_eq!(
        boundary
            .read(Path::new("stamped:12:30.txt"))
            .expect("colon read")
            .as_slice(),
        b"colon"
    );
    assert_eq!(
        boundary
            .read(Path::new("back\\slash.txt"))
            .expect("backslash read")
            .as_slice(),
        b"backslash"
    );
}
#[cfg(windows)]
#[test]
fn windows_reserved_names_refused() {
    let root = Scratch::new("reserved");
    let boundary = root.boundary();
    let before = listing(&root.0);
    for input in ["CON", "lpt9.txt", "name.", "name "] {
        assert!(
            matches!(boundary.stat(Path::new(input)), Err(ref error) if error.code == ErrorCode::Forbidden && is_unsafe(error))
        );
        assert!(listing(&root.0) == before);
    }
}
#[test]
fn read_and_read_bounded() {
    let root = Scratch::new("read");
    std::fs::write(root.0.join("f"), b"abcdef").expect("write fixture");
    let boundary = root.boundary();
    assert!(
        boundary
            .read(Path::new("f"))
            .unwrap_or_else(|_| panic!("read"))
            .as_slice()
            == b"abcdef"
    );
    assert!(
        boundary
            .read_bounded(Path::new("f"), 3)
            .unwrap_or_else(|_| panic!("bounded read"))
            .as_slice()
            == b"abc"
    );
}
#[test]
fn read_hard_link_refused() {
    let root = Scratch::new("links");
    std::fs::write(root.0.join("f"), b"data").expect("write fixture");
    std::fs::hard_link(root.0.join("f"), root.0.join("g")).expect("hard link");
    let boundary = root.boundary();
    assert!(
        matches!(boundary.read(Path::new("f")), Err(ref error) if error.code == ErrorCode::Forbidden && is_unsafe(error))
    );
}
#[test]
fn read_missing_is_not_found() {
    let root = Scratch::new("missing-read");
    let boundary = root.boundary();
    assert!(
        matches!(boundary.read(Path::new("missing")), Err(ref error) if error.code == ErrorCode::NotFound)
    );
}
#[test]
fn stat_file_identity_matches() {
    let root = Scratch::new("stat");
    let path = root.0.join("f");
    std::fs::write(&path, b"data").expect("write fixture");
    let expected = checked_path(&path, false)
        .unwrap_or_else(|_| panic!("identity"))
        .identity();
    assert!(
        root.boundary()
            .stat(Path::new("f"))
            .unwrap_or_else(|_| panic!("stat"))
            == expected
    );
}
#[test]
fn stat_missing_is_none() {
    let root = Scratch::new("missing-stat");
    assert!(
        root.boundary()
            .stat(Path::new("missing"))
            .unwrap_or_else(|_| panic!("stat"))
            .is_none()
    );
}
#[test]
fn list_is_sorted() {
    let root = Scratch::new("list");
    std::fs::write(root.0.join("b"), b"b").expect("write fixture");
    std::fs::write(root.0.join("a"), b"a").expect("write fixture");
    assert!(
        root.boundary()
            .list(Path::new(""))
            .unwrap_or_else(|_| panic!("list"))
            == vec![PathBuf::from("a"), PathBuf::from("b")]
    );
}
#[cfg(unix)]
#[test]
fn symlink_leaf_and_ancestor_refused() {
    let root = Scratch::new("symlink");
    let dir = root.0.join("dir");
    std::fs::create_dir(&dir).expect("folder");
    std::fs::write(dir.join("f"), b"data").expect("write fixture");
    crate::link_fixture::fixture_link(
        dir.join("f"),
        root.0.join("leaf"),
        wefton_host_state::fs_boundary::LinkKind::File(
            wefton_host_state::fs_boundary::FileFallback::FailClosed,
        ),
    )
    .expect("link");
    crate::link_fixture::fixture_link(
        &dir,
        root.0.join("link"),
        wefton_host_state::fs_boundary::LinkKind::Directory,
    )
    .expect("link");
    let boundary = root.boundary();
    assert!(matches!(boundary.read(Path::new("leaf")), Err(ref error) if is_unsafe(error)));
    assert!(matches!(boundary.read(Path::new("link/f")), Err(ref error) if is_unsafe(error)));
}
#[cfg(windows)]
#[test]
fn junction_ancestor_refused() {
    let root = Scratch::new("junction");
    let dir = root.0.join("dir");
    std::fs::create_dir(&dir).expect("folder");
    std::fs::write(dir.join("f"), b"data").expect("write fixture");
    let link = root.0.join("link");
    crate::link_fixture::security_redirect(&dir, &link).expect("junction");
    assert!(
        matches!(root.boundary().read(Path::new("link/f")), Err(ref error) if is_unsafe(error))
    );
}
#[cfg(windows)]
#[test]
fn junction_escape_refused() {
    let root = Scratch::new("junction-escape");
    let outside =
        std::env::temp_dir().join(format!("wefton-fsb1-outside-{}-escape", std::process::id()));
    let _ = std::fs::remove_dir_all(&outside);
    std::fs::create_dir_all(&outside).expect("create outside fixture");
    std::fs::write(outside.join("secret"), b"outside").expect("write fixture");
    let link = root.0.join("link");
    assert!(
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&outside)
            .status()
            .expect("junction")
            .success()
    );
    let boundary = root.boundary();
    let before = listing(&root.0);
    assert!(
        matches!(boundary.read(Path::new("link/secret")), Err(ref error) if is_unsafe(error)),
        "junction escape read refused"
    );
    assert!(
        matches!(boundary.stat(Path::new("link/secret")), Err(ref error) if is_unsafe(error)),
        "junction escape stat refused"
    );
    assert!(listing(&root.0) == before, "fixture listing changed");
    assert_eq!(
        std::fs::read(outside.join("secret")).expect("outside intact"),
        b"outside"
    );
    let _ = std::fs::remove_dir_all(&outside);
}
#[test]
fn unchanged_root_validates() {
    let root = Scratch::new("root-control");
    let boundary = root.boundary();
    boundary
        .validate_for_launch()
        .unwrap_or_else(|_| panic!("valid root"));
    assert!(root.0.is_dir());
}
#[test]
fn replaced_root_refused() {
    let scratch = Scratch::new("root-replaced");
    let root = scratch.0.join("root");
    std::fs::create_dir(&root).expect("folder");
    let identity = checked_path(&root, false)
        .unwrap_or_else(|_| panic!("identity"))
        .identity()
        .expect("identity");
    let boundary = acquire_filesystem_boundary(&AcquisitionRequest {
        registered_source: root.clone(),
        authorized_identity: identity,
    })
    .unwrap_or_else(|_| panic!("acquire"));
    std::fs::rename(&root, scratch.0.join("old")).expect("rename folder");
    std::fs::create_dir(&root).expect("replacement");
    assert!(
        matches!(boundary.validate_for_launch(), Err(ref error) if error.code == ErrorCode::Forbidden && is_unsafe(error))
    );
}
#[test]
fn lease_ancestor_swap_refused_without_effects() {
    let root = Scratch::new("lease-swap");
    let dir = root.0.join("d");
    std::fs::create_dir(&dir).expect("folder");
    std::fs::write(dir.join("f"), b"old").expect("write fixture");
    let boundary = root.boundary();
    let held = boundary
        .lease(
            Path::new("d/f"),
            &LeaseOptions {
                allow_missing: false,
                directory: false,
            },
        )
        .unwrap_or_else(|_| panic!("lease"));
    std::fs::rename(&dir, root.0.join("old")).expect("rename folder");
    std::fs::create_dir(&dir).expect("replacement");
    std::fs::write(dir.join("f"), b"new").expect("write replacement");
    let old_dir = root.0.join("old");
    let names = listing(&root.0);
    let new_names = listing(&dir);
    let old_names = listing(&old_dir);
    let contents = std::fs::read(dir.join("f")).expect("read replacement");
    let old_contents = std::fs::read(old_dir.join("f")).expect("read original");
    assert!(
        matches!(held.check_parents(), Err(ref error) if error.code == ErrorCode::Forbidden && is_unsafe(error))
    );
    assert!(listing(&root.0) == names);
    assert!(listing(&dir) == new_names);
    assert!(listing(&old_dir) == old_names);
    assert!(std::fs::read(dir.join("f")).expect("read replacement") == contents);
    assert!(std::fs::read(old_dir.join("f")).expect("read original") == old_contents);
}
#[test]
fn lease_leaf_swap_check_refused_without_effects() {
    let root = Scratch::new("lease-leaf-swap");
    let dir = root.0.join("d");
    std::fs::create_dir(&dir).expect("folder");
    std::fs::write(dir.join("f"), b"old").expect("write fixture");
    std::fs::write(dir.join("g"), b"new").expect("write replacement");
    let boundary = root.boundary();
    let held = boundary
        .lease(
            Path::new("d/f"),
            &LeaseOptions {
                allow_missing: false,
                directory: false,
            },
        )
        .unwrap_or_else(|_| panic!("lease"));
    held.check()
        .unwrap_or_else(|_| panic!("unswapped lease check"));
    std::fs::rename(dir.join("g"), dir.join("f")).expect("rename over leaf");
    let names = listing(&dir);
    let contents = std::fs::read(dir.join("f")).expect("read replacement");
    assert!(
        matches!(held.check(), Err(ref error) if error.code == ErrorCode::Forbidden && is_unsafe(error))
    );
    assert!(listing(&dir) == names, "folder listing changed");
    assert!(
        std::fs::read(dir.join("f")).expect("read after refusal") == contents,
        "leaf bytes changed"
    );
}
#[test]
fn capability_probe_available() {
    let root = Scratch::new("probe");
    assert!(matches!(filesystem_boundary_available(&root.0), Ok(true)));
}
#[test]
fn lease_unchanged_ancestor_control() {
    let root = Scratch::new("lease-control");
    let dir = root.0.join("d");
    std::fs::create_dir(&dir).expect("folder");
    std::fs::write(dir.join("f"), b"old").expect("write fixture");
    let boundary = root.boundary();
    let held = boundary
        .lease(
            Path::new("d/f"),
            &LeaseOptions {
                allow_missing: false,
                directory: false,
            },
        )
        .unwrap_or_else(|_| panic!("lease"));
    held.check_parents()
        .unwrap_or_else(|_| panic!("check parents"));
    assert!(dir.join("f").is_file());
}
#[test]
fn close_drops_boundary() {
    let root = Scratch::new("close");
    let boundary = root.boundary();
    boundary.close().unwrap_or_else(|_| panic!("close"));
    assert!(root.0.is_dir());
}
#[test]
fn matching_adapter_acquisition() {
    let root = Scratch::new("adapter-control");
    let request = root.request();
    let boundary = root
        .adapter()
        .acquire(&request)
        .unwrap_or_else(|_| panic!("acquire"));
    assert!(boundary.identity() == request.authorized_identity);
}

#[test]
fn edge_stat_empty() {
    let root = Scratch::new("stat-empty");
    let boundary = root.boundary();
    assert!(matches!(boundary.stat(Path::new("")), Ok(Some(_))));
}

#[test]
fn edge_stat_missing() {
    let root = Scratch::new("stat-missing");
    let boundary = root.boundary();
    assert!(matches!(boundary.stat(Path::new("missing")), Ok(None)));
}

#[test]
fn edge_stat_unicode() {
    let root = Scratch::new("stat-unicode");
    std::fs::write(root.0.join("文件"), b"abc").expect("write fixture");
    let boundary = root.boundary();
    assert!(matches!(boundary.stat(Path::new("文件")), Ok(Some(_))));
}

#[test]
fn edge_stat_whitespace() {
    let root = Scratch::new("stat-whitespace");
    if !cfg!(windows) {
        std::fs::write(root.0.join("   "), b"abc").expect("write fixture");
    }
    let boundary = root.boundary();
    if cfg!(windows) {
        assert!(matches!(boundary.stat(Path::new("   ")), Err(ref error) if is_unsafe(error)));
    } else {
        assert!(matches!(boundary.stat(Path::new("   ")), Ok(Some(_))));
    }
}

#[test]
fn edge_list_empty() {
    let root = Scratch::new("list-empty");
    let boundary = root.boundary();
    assert!(matches!(boundary.list(Path::new("")), Ok(ref entries) if entries.is_empty()));
}

#[test]
fn edge_list_missing() {
    let root = Scratch::new("list-missing");
    let boundary = root.boundary();
    assert!(
        matches!(boundary.list(Path::new("missing")), Err(ref error) if error.code == ErrorCode::NotFound)
    );
}

#[test]
fn edge_list_unicode() {
    let root = Scratch::new("list-unicode");
    std::fs::create_dir(root.0.join("文件")).expect("create folder");
    let boundary = root.boundary();
    assert!(matches!(boundary.list(Path::new("文件")), Ok(ref entries) if entries.is_empty()));
}

#[test]
fn edge_list_whitespace() {
    let root = Scratch::new("list-whitespace");
    if !cfg!(windows) {
        std::fs::create_dir(root.0.join("   ")).expect("create folder");
    }
    let boundary = root.boundary();
    if cfg!(windows) {
        assert!(matches!(boundary.list(Path::new("   ")), Err(ref error) if is_unsafe(error)));
    } else {
        assert!(matches!(boundary.list(Path::new("   ")), Ok(ref entries) if entries.is_empty()));
    }
}

#[test]
fn edge_read_empty() {
    let root = Scratch::new("read-empty");
    let boundary = root.boundary();
    assert!(matches!(boundary.read(Path::new("")), Err(ref error) if is_unsafe(error)));
}

#[test]
fn edge_read_missing() {
    let root = Scratch::new("read-missing");
    let boundary = root.boundary();
    assert!(
        matches!(boundary.read(Path::new("missing")), Err(ref error) if error.code == ErrorCode::NotFound)
    );
}

#[test]
fn edge_read_unicode() {
    let root = Scratch::new("read-unicode");
    std::fs::write(root.0.join("文件"), b"abc").expect("write fixture");
    let boundary = root.boundary();
    assert!(
        matches!(boundary.read(Path::new("文件")), Ok(ref bytes) if bytes.as_slice() == b"abc")
    );
}

#[test]
fn edge_read_whitespace() {
    let root = Scratch::new("read-whitespace");
    if !cfg!(windows) {
        std::fs::write(root.0.join("   "), b"abc").expect("write fixture");
    }
    let boundary = root.boundary();
    if cfg!(windows) {
        assert!(matches!(boundary.read(Path::new("   ")), Err(ref error) if is_unsafe(error)));
    } else {
        assert!(
            matches!(boundary.read(Path::new("   ")), Ok(ref bytes) if bytes.as_slice() == b"abc")
        );
    }
}

#[test]
fn edge_read_bounded_empty() {
    let root = Scratch::new("read_bounded-empty");
    let boundary = root.boundary();
    assert!(matches!(boundary.read_bounded(Path::new(""), 2), Err(ref error) if is_unsafe(error)));
}

#[test]
fn edge_read_bounded_missing() {
    let root = Scratch::new("read_bounded-missing");
    let boundary = root.boundary();
    assert!(
        matches!(boundary.read_bounded(Path::new("missing"), 2), Err(ref error) if error.code == ErrorCode::NotFound)
    );
}

#[test]
fn edge_read_bounded_unicode() {
    let root = Scratch::new("read_bounded-unicode");
    std::fs::write(root.0.join("文件"), b"abc").expect("write fixture");
    let boundary = root.boundary();
    assert!(
        matches!(boundary.read_bounded(Path::new("文件"), 2), Ok(ref bytes) if bytes.as_slice() == b"ab")
    );
}

#[test]
fn edge_read_bounded_whitespace() {
    let root = Scratch::new("read_bounded-whitespace");
    if !cfg!(windows) {
        std::fs::write(root.0.join("   "), b"abc").expect("write fixture");
    }
    let boundary = root.boundary();
    if cfg!(windows) {
        assert!(
            matches!(boundary.read_bounded(Path::new("   "), 2), Err(ref error) if is_unsafe(error))
        );
    } else {
        assert!(
            matches!(boundary.read_bounded(Path::new("   "), 2), Ok(ref bytes) if bytes.as_slice() == b"ab")
        );
    }
}

#[test]
fn edge_lease_empty() {
    let root = Scratch::new("lease-empty");
    let boundary = root.boundary();
    assert!(
        matches!(boundary.lease(Path::new(""), &LeaseOptions { allow_missing: false, directory: false }), Ok(ref held) if held.identity().is_some())
    );
}

#[test]
fn edge_lease_missing() {
    let root = Scratch::new("lease-missing");
    let boundary = root.boundary();
    assert!(
        matches!(boundary.lease(Path::new("missing"), &LeaseOptions { allow_missing: false, directory: false }), Err(ref error) if error.code == ErrorCode::NotFound)
    );
}

#[test]
fn edge_lease_unicode() {
    let root = Scratch::new("lease-unicode");
    std::fs::write(root.0.join("文件"), b"abc").expect("write fixture");
    let boundary = root.boundary();
    assert!(
        matches!(boundary.lease(Path::new("文件"), &LeaseOptions { allow_missing: false, directory: false }), Ok(ref held) if held.identity().is_some())
    );
}

#[test]
fn edge_lease_whitespace() {
    let root = Scratch::new("lease-whitespace");
    if !cfg!(windows) {
        std::fs::write(root.0.join("   "), b"abc").expect("write fixture");
    }
    let boundary = root.boundary();
    if cfg!(windows) {
        assert!(
            matches!(boundary.lease(Path::new("   "), &LeaseOptions { allow_missing: false, directory: false }), Err(ref error) if is_unsafe(error))
        );
    } else {
        assert!(
            matches!(boundary.lease(Path::new("   "), &LeaseOptions { allow_missing: false, directory: false }), Ok(ref held) if held.identity().is_some())
        );
    }
}

#[test]
fn edge_read_bounded_zero() {
    let root = Scratch::new("bounded-zero");
    std::fs::write(root.0.join("f"), b"abc").expect("write fixture");
    assert!(
        matches!(root.boundary().read_bounded(Path::new("f"), 0), Ok(ref bytes) if bytes.is_empty())
    );
}
#[test]
fn edge_probe_empty() {
    let result = filesystem_boundary_available(Path::new(""));
    if cfg!(target_os = "linux") {
        assert!(matches!(result, Ok(true)));
    } else {
        assert!(matches!(result, Ok(false)));
    }
}
#[test]
fn edge_probe_missing() {
    let root = Scratch::new("probe-missing");
    let path = root.0.join("missing");
    let result = filesystem_boundary_available(&path);
    if cfg!(target_os = "linux") {
        assert!(matches!(result, Ok(true)));
    } else {
        assert!(matches!(result, Ok(false)));
    }
}
#[test]
fn edge_probe_unicode() {
    let root = Scratch::new("probe-unicode");
    let path = root.0.join("目录");
    std::fs::create_dir(&path).expect("folder");
    assert!(matches!(filesystem_boundary_available(&path), Ok(true)));
}
#[test]
fn edge_probe_whitespace() {
    let root = Scratch::new("probe-space");
    let path = root.0.join("   ");
    if !path.is_dir() {
        std::fs::create_dir(&path).expect("folder");
    }
    assert!(matches!(filesystem_boundary_available(&path), Ok(true)));
}
#[test]
fn read_bounded_control() {
    let root = Scratch::new("bounded-control");
    std::fs::write(root.0.join("f"), b"abcdef").expect("write fixture");
    assert!(
        matches!(root.boundary().read_bounded(Path::new("f"), 3), Ok(ref bytes) if bytes.as_slice() == b"abc")
    );
}
#[test]
fn boundary_identity_control() {
    let root = Scratch::new("identity-control");
    let expected = root.request().authorized_identity;
    assert!(root.boundary().identity() == expected);
}
#[test]
fn lease_check_control() {
    let root = Scratch::new("check-control");
    std::fs::write(root.0.join("f"), b"data").expect("write fixture");
    let held = root
        .boundary()
        .lease(
            Path::new("f"),
            &LeaseOptions {
                allow_missing: false,
                directory: false,
            },
        )
        .unwrap_or_else(|_| panic!("lease"));
    held.check().unwrap_or_else(|_| panic!("check"));
    assert!(held.identity().is_some());
}
#[test]
fn lease_identity_control() {
    let root = Scratch::new("lease-identity");
    let path = root.0.join("f");
    std::fs::write(&path, b"data").expect("write fixture");
    let expected = checked_path(&path, false)
        .unwrap_or_else(|_| panic!("identity"))
        .identity();
    let held = root
        .boundary()
        .lease(
            Path::new("f"),
            &LeaseOptions {
                allow_missing: false,
                directory: false,
            },
        )
        .unwrap_or_else(|_| panic!("lease"));
    assert!(held.identity() == expected);
}
#[test]
fn lease_close_control() {
    let root = Scratch::new("lease-close");
    std::fs::write(root.0.join("f"), b"data").expect("write fixture");
    let held = root
        .boundary()
        .lease(
            Path::new("f"),
            &LeaseOptions {
                allow_missing: false,
                directory: false,
            },
        )
        .unwrap_or_else(|_| panic!("lease"));
    held.close().unwrap_or_else(|_| panic!("close"));
    assert!(root.0.join("f").is_file());
}
#[test]
fn lease_identity_edge() {
    let root = Scratch::new("lease-edge");
    std::fs::write(root.0.join("f"), b"abc").expect("write fixture");
    let boundary = root.boundary();
    assert!(
        matches!(boundary.lease(Path::new("f"), &LeaseOptions { allow_missing: false, directory: false }), Ok(ref held) if held.identity().is_some())
    );
}
#[test]
fn lease_options_control() {
    let root = Scratch::new("lease-options");
    std::fs::write(root.0.join("f"), b"abc").expect("write fixture");
    let boundary = root.boundary();
    assert!(
        matches!(boundary.lease(Path::new("f"), &LeaseOptions { allow_missing: false, directory: false }), Ok(ref held) if held.identity().is_some())
    );
}
#[test]
fn read_bounded_limit_edge() {
    let root = Scratch::new("bounded-limit");
    std::fs::write(root.0.join("f"), b"abcdef").expect("write fixture");
    assert!(
        matches!(root.boundary().read_bounded(Path::new("f"), 3), Ok(ref bytes) if bytes.as_slice() == b"abc")
    );
}

#[cfg(windows)]
#[test]
fn credential_path_refuses_junction_ancestor() {
    use wefton_state_ports::filesystem::FilesystemPort;

    let root = Scratch::new("login-junction");
    let outside = root.0.join("outside");
    let logins = root.0.join("logins");
    std::fs::create_dir(&outside).expect("outside directory");
    std::fs::create_dir(&logins).expect("login directory");
    std::fs::write(outside.join("credential.json"), b"fixture")
        .expect("outside credential fixture");
    let staged = root.0.join("staged");
    crate::link_fixture::security_redirect(&outside, &staged).expect("outside junction");
    let alias = logins.join("redirect");
    std::fs::rename(staged, &alias).expect("plant junction in login path");
    let credential = alias.join("credential.json");
    let host = wefton_host_state::fs_boundary::host_filesystem_adapter(&root.0).expect("adapter");
    assert!(matches!(host.checked_path(&credential, false), Err(ref error) if is_unsafe(error)));
    assert!(
        matches!(host.credential_file_metadata(&credential), Err(ref error) if is_unsafe(error))
    );
    assert_eq!(
        std::fs::read(outside.join("credential.json")).expect("fixture intact"),
        b"fixture"
    );
}

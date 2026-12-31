#![cfg(target_os = "linux")]

use std::os::unix::fs::MetadataExt;
use std::path::Path;
use wefton_state_ports::filesystem::{
    AcquisitionRequest, FilesystemPort, disposable_copy_path, release_disposable_copy,
};

#[test]
fn copy_and_release() {
    let base = std::env::temp_dir().join(format!("wefton-copy-b-{}", std::process::id()));
    std::fs::create_dir(&base).unwrap();
    let source = base.join("source");
    let parent = base.join("parent");
    std::fs::create_dir(&source).unwrap();
    std::fs::create_dir(&parent).unwrap();
    std::fs::write(source.join("file"), b"original").unwrap();
    std::fs::create_dir(source.join(".git")).unwrap();
    std::fs::write(source.join(".git/config"), b"secret").unwrap();
    std::fs::create_dir(source.join("nested")).unwrap();
    std::fs::write(source.join("nested/.git"), b"gitdir: elsewhere").unwrap();
    crate::link_fixture::fixture_link(
        "/outside",
        source.join("link"),
        wefton_host_state::fs_boundary::LinkKind::File(
            wefton_host_state::fs_boundary::FileFallback::FailClosed,
        ),
    )
    .unwrap();
    let adapter = wefton_host_state::fs_boundary::host_filesystem_adapter(&base).unwrap();
    let identity = adapter
        .checked_path(&source, false)
        .unwrap()
        .identity()
        .unwrap();
    let request = AcquisitionRequest {
        registered_source: source.clone(),
        authorized_identity: identity,
    };
    let socket_path = source.join("socket");
    let socket = std::os::unix::net::UnixListener::bind(&socket_path).unwrap();
    assert!(
        adapter
            .allocate_disposable_copy(&request, Path::new(""), &parent)
            .is_err()
    );
    assert_eq!(std::fs::read_dir(&parent).unwrap().count(), 0);
    drop(socket);
    std::fs::remove_file(socket_path).unwrap();
    let mut first = adapter
        .allocate_disposable_copy(&request, Path::new(""), &parent)
        .unwrap();
    let mut second = adapter
        .allocate_disposable_copy(&request, Path::new(""), &parent)
        .unwrap();
    let path = disposable_copy_path(&first).to_path_buf();
    assert_ne!(path, disposable_copy_path(&second));
    assert_eq!(std::fs::read(path.join("file")).unwrap(), b"original");
    assert_ne!(
        std::fs::metadata(path.join("file")).unwrap().ino(),
        std::fs::metadata(source.join("file")).unwrap().ino()
    );
    assert_eq!(
        std::fs::read_link(path.join("link")).unwrap(),
        Path::new("/outside")
    );
    assert!(!path.join(".git").exists());
    assert!(!path.join("nested/.git").exists());
    let moved = parent.join("moved");
    std::fs::rename(&path, &moved).unwrap();
    std::fs::create_dir(&path).unwrap();
    let error = release_disposable_copy(&mut first).unwrap_err();
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::Forbidden
    );
    assert_eq!(
        error.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "EUNSAFE".to_owned()
        ))
    );
    std::fs::remove_dir(&path).unwrap();
    std::fs::rename(&moved, &path).unwrap();
    release_disposable_copy(&mut first).unwrap();
    release_disposable_copy(&mut first).unwrap();
    release_disposable_copy(&mut second).unwrap();
    assert_eq!(std::fs::read_dir(&parent).unwrap().count(), 0);
    assert_eq!(std::fs::read(source.join("file")).unwrap(), b"original");
    std::fs::remove_dir_all(base).unwrap();
}

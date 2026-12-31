//! ACCEPTANCE:
use std::path::Path;
use wefton_host_state::fs_boundary::host_filesystem_adapter;
use wefton_state_ports::filesystem::{AcquisitionRequest, FilesystemPort};

#[test]
fn canonicalized_temp_root_round_trips_through_boundary() {
    let base = std::fs::canonicalize(std::env::temp_dir()).unwrap();
    let root = tempfile::Builder::new()
        .prefix("winfix pathnorm ")
        .tempdir_in(&base)
        .unwrap();
    let fs = host_filesystem_adapter(root.path()).unwrap();
    let bound = fs.bound_data_root().unwrap();
    assert_eq!(bound, fs.real_path(Path::new(".")).unwrap());
    std::fs::create_dir_all(root.path().join("sub")).unwrap();
    let real = fs.real_path(Path::new("sub")).unwrap();
    assert!(real.starts_with(&bound), "real path stays under bound root");
    let pin = fs.checked_path(root.path(), false).unwrap();
    let boundary = fs
        .acquire(&AcquisitionRequest {
            registered_source: root.path().to_path_buf(),
            authorized_identity: pin.identity().unwrap(),
        })
        .unwrap();
    boundary.create_directory(Path::new("reports")).unwrap();
    boundary
        .create_file(Path::new("reports/r1.md"), b"report", 0o600)
        .unwrap();
    assert_eq!(
        boundary.read(Path::new("reports/r1.md")).unwrap(),
        b"report"
    );
    boundary.validate_for_launch().unwrap();
}

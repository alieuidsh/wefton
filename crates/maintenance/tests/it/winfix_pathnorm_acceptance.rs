//! ACCEPTANCE:
use std::path::Path;
use wefton_host_state::fs_boundary::host_filesystem_adapter;
use wefton_maintenance::ops_retention_host::same_protected_path;

#[test]
fn protected_path_matches_across_verbatim_and_plain_spellings() {
    let root = tempfile::tempdir().unwrap();
    let plain = root.path().join("data");
    std::fs::create_dir_all(&plain).unwrap();
    let canonical = std::fs::canonicalize(&plain).unwrap();
    let fs = host_filesystem_adapter(root.path()).unwrap();
    assert!(
        same_protected_path(&fs, &canonical, &plain).unwrap(),
        "canonicalized and plain spellings of one directory are the same protected path"
    );
    assert!(
        same_protected_path(&fs, &plain, Path::new(&canonical)).unwrap(),
        "the comparison is symmetric across spellings"
    );
}

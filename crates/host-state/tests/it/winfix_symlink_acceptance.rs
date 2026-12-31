//! ACCEPTANCE:

use std::path::Path;
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_host_state::fs_boundary::acquire_filesystem_boundary;
use wefton_host_state::fs_identity::checked_path;
use wefton_state_ports::filesystem::{AcquisitionRequest, PinnedEntry};

use crate::u_c5_hs_fsb2_common::symlink_privilege_available;

#[test]
fn symlink_privilege_refusal_is_typed() {
    let fixture = tempfile::tempdir().expect("create fixture");
    let root = fixture.path().to_path_buf();
    let identity = checked_path(&root, false)
        .unwrap_or_else(|_| panic!("root lease"))
        .identity()
        .expect("root identity");
    let boundary = acquire_filesystem_boundary(&AcquisitionRequest {
        registered_source: root.clone(),
        authorized_identity: identity,
    })
    .unwrap_or_else(|_| panic!("boundary"));
    let can_create = symlink_privilege_available();
    eprintln!("native symlink creation available: {can_create}");
    std::fs::write(root.join("file"), b"fixture").unwrap();
    std::fs::create_dir(root.join("dir")).unwrap();
    for (link, target, directory) in [("file-link", "file", false), ("dir-link", "dir", true)] {
        let result = boundary.create_symlink(Path::new(link), Path::new(target), directory);
        if can_create {
            result.expect("create link");
            assert_eq!(
                std::fs::read_link(root.join(link)).expect("read link"),
                Path::new(target)
            );
        } else if directory {
            result.expect("directory link creation falls back to a junction");
            let junction_target = boundary
                .read_link(Path::new(link))
                .expect("read junction")
                .expect("the boundary recognizes the junction as a link");
            assert!(junction_target.is_absolute());
            assert_eq!(
                std::fs::canonicalize(junction_target).expect("resolve junction target"),
                std::fs::canonicalize(root.join(target)).expect("resolve fixture directory")
            );
        } else {
            let error = result.expect_err("file symlink creation without privilege must refuse");
            assert_eq!(error.code, ErrorCode::Unsupported);
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String(
                    "file_symlink_privilege_unavailable".into()
                ))
            );
            assert!(
                error.message.contains("Developer Mode"),
                "refusal names the remediation: {}",
                error.message
            );
            assert_eq!(
                std::fs::symlink_metadata(root.join(link))
                    .unwrap_err()
                    .kind(),
                std::io::ErrorKind::NotFound
            );
        }
    }
}

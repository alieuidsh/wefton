#![allow(dead_code)]

use std::path::Path;
use wefton_foundation::core_error::WeftonError;
#[cfg(windows)]
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_host_state::fs_boundary::{CreatedLink, LinkKind, create_link};

pub(crate) fn fixture_link(
    target: impl AsRef<Path>,
    link: impl AsRef<Path>,
    kind: LinkKind,
) -> Result<CreatedLink, WeftonError> {
    create_link(target.as_ref(), link.as_ref(), kind)
}

pub(crate) fn security_redirect(target: &Path, link: &Path) -> Result<CreatedLink, WeftonError> {
    #[cfg(windows)]
    let kind = LinkKind::Junction;
    #[cfg(unix)]
    let kind = LinkKind::Directory;
    fixture_link(target, link, kind)
}

pub(crate) fn file_link_created(result: Result<(), WeftonError>, _link: &Path) -> bool {
    match result {
        Ok(()) => true,
        #[cfg(unix)]
        Err(error) => panic!("{error:?}"),
        #[cfg(windows)]
        Err(error) => {
            assert_eq!(error.code, ErrorCode::Unsupported);
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String(
                    "file_symlink_privilege_unavailable".into()
                ))
            );
            assert_eq!(
                std::fs::symlink_metadata(_link).unwrap_err().kind(),
                std::io::ErrorKind::NotFound
            );
            false
        }
    }
}

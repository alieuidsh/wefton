#![allow(clippy::result_large_err)]
use std::path::Path;
use wefton_contracts::platform_records::{
    BackendSpawnRequest, ClockEvidence, PlatformError, PlatformErrorClass,
};
use wefton_foundation::core_error::JsonValue;
use wefton_foundation::core_error::WeftonError;

pub trait RuntimeCatalog: Send + Sync {
    fn profiles(&self) -> Result<Vec<JsonValue>, WeftonError>;
}

pub(crate) fn run_check_unavailable() -> WeftonError {
    WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "sandboxed verification requires a disposable copy".to_string(),
        details: std::collections::BTreeMap::from([(
            "reason".to_string(),
            wefton_foundation::core_error::JsonValue::String("sandbox_unavailable".to_string()),
        )]),
    }
}

pub(crate) fn error(
    request: &BackendSpawnRequest,
    class: PlatformErrorClass,
    reason: &str,
) -> PlatformError {
    PlatformError {
        interface_revision: request.interface_revision.clone(),
        schema_version: request.schema_version,
        request_id: request.request_id.clone(),
        scope: request.scope.clone(),
        deadline_exceeded: class == PlatformErrorClass::Deadline,
        class,
        reason_code: reason.into(),
        retryable: false,
        phase: "linux_profile".into(),
        owned_identity: None,
        message_key: String::new(),
        message_args: Default::default(),
        remedy_key: String::new(),
    }
}
pub(crate) fn deadline(request: &BackendSpawnRequest) -> bool {
    request.deadline.remaining_ms > 0
        && !(request.deadline.clock_evidence == ClockEvidence::Verified
            && request
                .deadline
                .absolute_not_after_utc
                .is_some_and(|d| std::time::SystemTime::now() >= d))
}
pub(crate) fn matches(original: &BackendSpawnRequest, current: &BackendSpawnRequest) -> bool {
    let a = &original.deadline;
    let b = &current.deadline;
    if a.operation_id != b.operation_id
        || a.phase != b.phase
        || b.remaining_ms > a.remaining_ms
        || a.clock_evidence != b.clock_evidence
        || matches!(
            (a.absolute_not_after_utc, b.absolute_not_after_utc),
            (Some(_), None)
        )
        || matches!((a.absolute_not_after_utc, b.absolute_not_after_utc), (Some(old), Some(new)) if new > old)
    {
        return false;
    }
    let mut current = current.clone();
    current.deadline = original.deadline.clone();
    *original == current
}

pub fn credential_in_logins(root: &Path, file: &Path) -> bool {
    let Ok(root) = root.canonicalize() else {
        return false;
    };
    let Ok(logins) = root.join("logins").canonicalize() else {
        return false;
    };
    let Ok(file) = file.canonicalize() else {
        return false;
    };
    logins == root.join("logins") && file != logins && file.starts_with(logins)
}

#[cfg(test)]
#[path = "../../host-state/tests/it/link_fixture/mod.rs"]
mod link_fixture;

#[cfg(test)]
mod location_tests {
    use super::{credential_in_logins, link_fixture};

    #[cfg(windows)]
    fn symlink_privilege_available() -> bool {
        static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *AVAILABLE.get_or_init(|| {
            let base =
                std::env::temp_dir().join(format!("wefton-link-probe-{}", std::process::id()));
            std::fs::create_dir(&base).expect("create symlink probe directory");
            std::fs::write(base.join("target"), b"probe").expect("create symlink probe file");
            std::fs::create_dir(base.join("target-dir"))
                .expect("create symlink probe target directory");
            let result = std::os::windows::fs::symlink_file("target", base.join("file-link"))
                .and_then(|()| {
                    std::os::windows::fs::symlink_dir("target-dir", base.join("dir-link"))
                });
            std::fs::remove_dir_all(&base).expect("clean up symlink probe directory");
            match result {
                Ok(()) => true,
                Err(error) if error.raw_os_error() == Some(1314) => false,
                Err(error) => panic!("unexpected symlink probe failure: {error}"),
            }
        })
    }

    #[test]
    fn confines_credential_to_logins() {
        #[cfg(windows)]
        if !symlink_privilege_available() {
            eprintln!("SKIP symlink test without symlink privilege (os error 1314)");
            return;
        }
        let root = std::env::temp_dir().join(format!("wefton login 測試-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(root.join("logins")).unwrap();
        std::fs::write(root.join("logins/inside"), "fake").unwrap();
        std::fs::write(root.join("outside"), "fake").unwrap();
        let staged = root.join("redirect");
        #[cfg(unix)]
        link_fixture::fixture_link(
            root.join("outside"),
            &staged,
            wefton_host_state::fs_boundary::LinkKind::File(
                wefton_host_state::fs_boundary::FileFallback::FailClosed,
            ),
        )
        .expect("outside file link");
        #[cfg(windows)]
        link_fixture::security_redirect(&root, &staged).expect("outside junction");
        std::fs::rename(staged, root.join("logins/link")).expect("plant login redirect");
        assert!(credential_in_logins(&root, &root.join("logins/inside")));
        assert!(!credential_in_logins(&root, &root.join("outside")));
        assert!(!credential_in_logins(
            &root,
            &root.join("logins/../outside")
        ));
        #[cfg(unix)]
        let escaped = root.join("logins/link");
        #[cfg(windows)]
        let escaped = root.join("logins/link/outside");
        assert!(!credential_in_logins(&root, &escaped));
        std::fs::remove_dir_all(root).unwrap();
    }
}

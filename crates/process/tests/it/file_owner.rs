use std::time::Duration;

#[test]
fn set_file_owner_applies_sid_on_windows_and_reports_unsupported_elsewhere() {
    #[cfg(windows)]
    {
        let dir = tempfile::tempdir().expect("fixture tempdir");
        let file = dir.path().join("owned.txt");
        std::fs::write(&file, b"probe").expect("write probe file");
        let identity = wefton_host_state::platform_scope::platform_scope(dir.path())
            .expect("platform scope")
            .user_identity;
        let sid = identity.strip_prefix("sid:").expect("sid identity");
        wefton_process::file_owner::set_file_owner(&file, sid, Duration::from_secs(60))
            .expect("set file owner");
    }
    #[cfg(not(windows))]
    {
        let error = wefton_process::file_owner::set_file_owner(
            std::path::Path::new("probe-owned.txt"),
            "S-1-5-32-544",
            Duration::from_secs(5),
        )
        .expect_err("unsupported off windows");
        assert_eq!(
            error.code,
            wefton_foundation::core_error::ErrorCode::Unsupported
        );
    }
}

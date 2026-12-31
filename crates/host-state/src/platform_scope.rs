pub fn platform_scope(
    root: &std::path::Path,
) -> Result<
    wefton_contracts::platform_records::PlatformScope,
    wefton_foundation::core_error::WeftonError,
> {
    let (root, user_identity) = crate::file_credential_store::identity(root)?;
    let data_dir_identity =
        root.to_str()
            .ok_or_else(|| wefton_foundation::core_error::WeftonError {
                code: wefton_foundation::core_error::ErrorCode::InvalidInput,
                message: "data root identity is not representable".into(),
                details: Default::default(),
            })?;
    Ok(wefton_contracts::platform_records::PlatformScope {
        os: std::env::consts::OS.into(),
        user_identity,
        data_dir_identity: data_dir_identity.into(),
        project_id: None,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    #[cfg(unix)]
    fn scope_uses_the_selected_root_and_effective_identity() {
        let root = tempfile::tempdir().unwrap();
        let scope = super::platform_scope(root.path()).unwrap();
        assert_eq!(
            scope.data_dir_identity,
            root.path().canonicalize().unwrap().to_str().unwrap()
        );
        assert!(scope.user_identity.starts_with("uid:"));
        assert_eq!(scope.os, std::env::consts::OS);
        assert_eq!(scope.project_id, None);
        assert!(super::platform_scope(std::path::Path::new("relative")).is_err());
    }
}

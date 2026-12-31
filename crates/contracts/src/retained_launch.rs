pub trait RetainedLaunchOwner: Send + Sync {
    fn work(&self) -> &crate::platform_tree_records::WorkIdentity;
    fn work_ref(&self) -> Option<&str> {
        None
    }
    fn lease_id(&self) -> &str;
    fn release_after_verified_close(
        &self,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Ok(())
    }
    fn verify(
        &self,
        scope: &crate::platform_records::PlatformScope,
        launch: &crate::launch_scope::LaunchScope,
        lease: &crate::platform_policy_records::InstallationLease,
    ) -> Result<(), wefton_foundation::core_error::WeftonError>;
}

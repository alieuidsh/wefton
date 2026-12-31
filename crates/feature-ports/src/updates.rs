#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedVersion;

/// The launch side of a run-lease grant. The grant writes the lease into the
/// install's lease record in its own transaction before it calls here; the
/// commit only fences the launch (work claim check) and files the audit
/// obligations. `_expected_version` and `_fields` describe the after-image the
/// grant wrote and are not written again.
pub trait NativeLaunchCommit: Send {
    fn identity(&self) -> &wefton_contracts::platform_tree_records::WorkIdentity;
    fn commit_run_use(
        &mut self,
        _group_id: &str,
        _expected_version: Option<u64>,
        _fields: &std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
    ) -> Result<(), wefton_foundation::core_error::WeftonError>;
    /// `commit_run_use` plus one audit record per dropped `reclaimed` lease; default: refused.
    fn commit_run_use_reclaiming(
        &mut self,
        _group_id: &str,
        _expected_version: Option<u64>,
        _fields: &std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
        _reclaimed: &[wefton_contracts::platform_policy_records::InstallationLease],
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "run lease reclaim is unavailable".into(),
            details: std::collections::BTreeMap::from([(
                "reason".to_string(),
                wefton_foundation::core_error::JsonValue::String(
                    "run_lease_reclaim_unavailable".into(),
                ),
            )]),
        })
    }
}

pub trait UpdateService: Send + Sync {
    fn select_version(
        &self,
        _runtime_id: &str,
    ) -> Result<
        wefton_contracts::platform_policy_records::VersionSelectionResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn stage(
        &self,
        _version: &wefton_contracts::platform_policy_records::LaunchVersionIdentity,
    ) -> Result<crate::updates::StagedVersion, wefton_foundation::core_error::WeftonError>;
    fn lease(
        &self,
        _request: &wefton_contracts::platform_policy_records::LeaseRequest,
    ) -> Result<
        wefton_contracts::platform_policy_records::LeaseResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn lease_for_launch(
        &self,
        _request: &wefton_contracts::platform_policy_records::LeaseRequest,
        _commit: &mut dyn crate::updates::NativeLaunchCommit,
    ) -> Result<
        wefton_contracts::platform_policy_records::LeaseResult,
        wefton_foundation::core_error::WeftonError,
    >;
}

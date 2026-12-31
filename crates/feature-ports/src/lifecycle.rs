#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LifecycleClaimAcquireRequest {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: wefton_contracts::platform_records::PlatformScope,
    pub reason_code: String,
    pub operation_id: String,
    pub requester_identity: String,
    pub deadline: wefton_contracts::platform_records::PlatformDeadline,
    pub data_dir_identity: String,
    pub owner_identity: String,
    pub owner_epoch: u64,
    pub expected_fencing_revision: u64,
    pub resource_identity: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LifecycleClaimReleaseRequest {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: wefton_contracts::platform_records::PlatformScope,
    pub reason_code: String,
    pub operation_id: String,
    pub requester_identity: String,
    pub deadline: wefton_contracts::platform_records::PlatformDeadline,
    pub data_dir_identity: String,
    pub owner_identity: String,
    pub owner_epoch: u64,
    pub fencing_revision: u64,
    pub resource_identity: String,
    pub claim_ref: String,
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub trait LifecycleService: Send + Sync {
    fn stop_intent_revision(
        &self,
        _scope: &wefton_contracts::platform_records::PlatformScope,
    ) -> Result<u64, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "stop intent owner is unavailable".into(),
            details: [(
                "reason".into(),
                wefton_foundation::core_error::JsonValue::String(
                    "stop_intent_owner_unavailable".into(),
                ),
            )]
            .into_iter()
            .collect(),
        })
    }
    fn register_tree(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeRegistrationResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn acquire_claim(
        &self,
        _request: &crate::lifecycle::LifecycleClaimAcquireRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::LifecycleClaimResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn release_claim(
        &self,
        _request: &crate::lifecycle::LifecycleClaimReleaseRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::LifecycleClaimResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn liveness(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeLivenessResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn close(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeCloseResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn resolve_native_owner_refs(
        &self,
        _scope: &wefton_contracts::platform_records::PlatformScope,
        _runtime_id: &str,
        _install_ids: &[String],
        _work_identity_refs: &[String],
        _tree_identity_refs: &[String],
        _claim: Option<&wefton_contracts::platform_tree_records::LifecycleClaim>,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<
        Option<(
            Vec<wefton_contracts::platform_tree_records::WorkIdentity>,
            Vec<wefton_contracts::platform_tree_records::ProcessTreeIdentity>,
        )>,
        wefton_foundation::core_error::WeftonError,
    > {
        Ok(None)
    }
    /// Remove a previously registered process tree belonging to the caller's claim/identity.
    ///
    /// Contract: `Ok(true)` means the durable row was removed, `Ok(false)` means the row was
    /// already absent (idempotent), and any owner mismatch or storage/lock failure MUST return
    /// `Err(...)` so callers retain retry state.
    fn deregister_tree(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message:
                "lifecycle tree deregistration is unavailable / 生命週期樹取消註冊服務無法使用"
                    .into(),
            details: [(
                "reason".into(),
                wefton_foundation::core_error::JsonValue::String(
                    "lifecycle_deregister_tree_unavailable".into(),
                ),
            )]
            .into_iter()
            .collect(),
        })
    }
    fn list_registered_trees(
        &self,
        _scope: &wefton_contracts::platform_records::PlatformScope,
    ) -> Result<
        Vec<wefton_contracts::platform_tree_records::ProcessTreeIdentity>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "lifecycle tree listing is unavailable / 生命週期樹查詢服務無法使用".into(),
            details: [(
                "reason".into(),
                wefton_foundation::core_error::JsonValue::String(
                    "lifecycle_list_trees_unavailable".into(),
                ),
            )]
            .into_iter()
            .collect(),
        })
    }
    fn current_claim_epoch(
        &self,
        _scope: &wefton_contracts::platform_records::PlatformScope,
        _resource_identity: &str,
    ) -> Result<u64, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "lifecycle claim epoch is unavailable / 生命週期宣告紀元服務無法使用".into(),
            details: [(
                "reason".into(),
                wefton_foundation::core_error::JsonValue::String(
                    "lifecycle_claim_epoch_unavailable".into(),
                ),
            )]
            .into_iter()
            .collect(),
        })
    }
    fn persist_stop_intent(
        &self,
        _scope: &wefton_contracts::platform_records::PlatformScope,
        _reason: &str,
    ) -> Result<u64, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "stop intent owner is unavailable / 停止意圖擁有者無法使用".into(),
            details: [(
                "reason".into(),
                wefton_foundation::core_error::JsonValue::String(
                    "stop_intent_owner_unavailable".into(),
                ),
            )]
            .into_iter()
            .collect(),
        })
    }
    fn resume_intent(
        &self,
        _scope: &wefton_contracts::platform_records::PlatformScope,
    ) -> Result<u64, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "stop intent owner is unavailable / 停止意圖擁有者無法使用".into(),
            details: [(
                "reason".into(),
                wefton_foundation::core_error::JsonValue::String(
                    "stop_intent_owner_unavailable".into(),
                ),
            )]
            .into_iter()
            .collect(),
        })
    }
    fn quiesce(
        &self,
        _event: &wefton_contracts::platform_recovery_records::LifecycleEvent,
    ) -> Result<
        (
            wefton_contracts::platform_recovery_records::RecoveryFlushResult,
            Vec<wefton_contracts::platform_tree_records::TreeCloseResult>,
        ),
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "lifecycle quiesce is unavailable / 生命週期靜止服務無法使用".into(),
            details: [(
                "reason".into(),
                wefton_foundation::core_error::JsonValue::String(
                    "lifecycle_quiesce_unavailable".into(),
                ),
            )]
            .into_iter()
            .collect(),
        })
    }
}

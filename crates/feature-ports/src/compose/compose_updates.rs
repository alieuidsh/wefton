pub(super) fn lease_for_launch(
    handles: &super::ServiceHandles,
    request: &wefton_contracts::platform_policy_records::LeaseRequest,
    commit: &mut dyn crate::updates::NativeLaunchCommit,
) -> Result<
    wefton_contracts::platform_policy_records::LeaseResult,
    wefton_foundation::core_error::WeftonError,
> {
    slot_get!(handles, Updates)?.lease_for_launch(request, commit)
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(super) fn resolve_native_owner_refs(
    handles: &super::ServiceHandles,
    scope: &wefton_contracts::platform_records::PlatformScope,
    runtime_id: &str,
    install_ids: &[String],
    work_identity_refs: &[String],
    tree_identity_refs: &[String],
    claim: Option<&wefton_contracts::platform_tree_records::LifecycleClaim>,
    deadline: &wefton_contracts::platform_records::PlatformDeadline,
) -> Result<
    Option<(
        Vec<wefton_contracts::platform_tree_records::WorkIdentity>,
        Vec<wefton_contracts::platform_tree_records::ProcessTreeIdentity>,
    )>,
    wefton_foundation::core_error::WeftonError,
> {
    slot_get!(handles, Lifecycle)?.resolve_native_owner_refs(
        scope,
        runtime_id,
        install_ids,
        work_identity_refs,
        tree_identity_refs,
        claim,
        deadline,
    )
}

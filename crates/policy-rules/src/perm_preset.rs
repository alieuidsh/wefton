use std::collections::BTreeMap;
use wefton_contracts::platform_policy_records::NetworkMode;
use wefton_foundation::core_error::{ErrorCode, JsonValue, wefton_error};
use wefton_foundation::redact::held_value_registry;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PermissionPresetName {
    ReadOnly,
    WorkspaceWrite,
    AllowlistWrite,
    FullAccess,
    Custom,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalMode {
    Ask,
    Never,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallAccess {
    ReadOnly,
    WorkspaceWrite,
    FullAccess,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionPreset {
    pub name: crate::perm_preset::PermissionPresetName,
    pub network: wefton_contracts::platform_policy_records::NetworkMode,
    pub approval: crate::perm_preset::ApprovalMode,
    pub call_access: crate::perm_preset::CallAccess,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectivePermissionPolicy {
    pub preset_name: crate::perm_preset::PermissionPresetName,
    pub network: Option<wefton_contracts::platform_policy_records::NetworkMode>,
    pub approval: crate::perm_preset::ApprovalMode,
    pub call_access: crate::perm_preset::CallAccess,
    pub stored: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionTransition {
    pub from: crate::perm_preset::EffectivePermissionPolicy,
    pub to: crate::perm_preset::EffectivePermissionPolicy,
    pub added_allowlist_destinations: Vec<String>,
    pub confirmed: bool,
}

pub fn preset_table() -> Vec<crate::perm_preset::PermissionPreset> {
    use PermissionPresetName as P;
    let row = |name, network, approval, call_access| PermissionPreset {
        name,
        network,
        approval,
        call_access,
    };
    vec![
        row(
            P::ReadOnly,
            NetworkMode::None,
            ApprovalMode::Ask,
            CallAccess::ReadOnly,
        ),
        row(
            P::WorkspaceWrite,
            NetworkMode::None,
            ApprovalMode::Ask,
            CallAccess::WorkspaceWrite,
        ),
        row(
            P::AllowlistWrite,
            NetworkMode::Allowlist,
            ApprovalMode::Ask,
            CallAccess::WorkspaceWrite,
        ),
        row(
            P::FullAccess,
            NetworkMode::Full,
            ApprovalMode::Never,
            CallAccess::FullAccess,
        ),
    ]
}

pub fn resolve_effective_policy(
    preset: Option<crate::perm_preset::PermissionPresetName>,
    sandbox_network: Option<wefton_contracts::platform_policy_records::NetworkMode>,
    _confirmed_custom: bool,
) -> Result<crate::perm_preset::EffectivePermissionPolicy, wefton_foundation::core_error::WeftonError>
{
    let Some(name) = preset else {
        let mut policy = EffectivePermissionPolicy {
            preset_name: PermissionPresetName::Custom,
            stored: sandbox_network.is_some(),
            network: sandbox_network,
            approval: ApprovalMode::Ask,
            call_access: CallAccess::WorkspaceWrite,
        };
        policy.preset_name = preset_display_name(&policy);
        return Ok(policy);
    };
    let Some(row) = preset_table()
        .into_iter()
        .find(|r| same_name(&r.name, &name))
    else {
        return Err(wefton_error(
            ErrorCode::InvalidInput,
            "custom is not a preset: name read-only, workspace-write, allowlist-write or full-access",
            &BTreeMap::new(),
            &held_value_registry(),
        ));
    };
    let conflict = sandbox_network
        .as_ref()
        .is_some_and(|explicit| !same_network(explicit, &row.network));
    Ok(EffectivePermissionPolicy {
        preset_name: if conflict {
            PermissionPresetName::Custom
        } else {
            row.name
        },
        network: Some(sandbox_network.unwrap_or(row.network)),
        approval: row.approval,
        call_access: row.call_access,
        stored: true,
    })
}

pub fn assert_permission_transition(
    _transition: &crate::perm_preset::PermissionTransition,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    Ok(())
}

pub fn preset_display_name(
    policy: &crate::perm_preset::EffectivePermissionPolicy,
) -> crate::perm_preset::PermissionPresetName {
    let Some(network) = policy.network.as_ref() else {
        return PermissionPresetName::Custom;
    };
    preset_table()
        .into_iter()
        .find(|r| {
            same_network(&r.network, network)
                && matches!(
                    (&r.approval, &policy.approval),
                    (ApprovalMode::Ask, ApprovalMode::Ask)
                        | (ApprovalMode::Never, ApprovalMode::Never)
                )
                && same_access(&r.call_access, &policy.call_access)
        })
        .map_or(PermissionPresetName::Custom, |r| r.name)
}

pub fn assert_launch_permitted(
    policy: &crate::perm_preset::EffectivePermissionPolicy,
    requires_write: bool,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    if requires_write && matches!(policy.call_access, CallAccess::ReadOnly) {
        let mut details = BTreeMap::new();
        details.insert(
            "reason".to_string(),
            JsonValue::String("read_only".to_string()),
        );
        return Err(wefton_error(
            ErrorCode::Forbidden,
            "launch refused: the project is read-only",
            &details,
            &held_value_registry(),
        ));
    }
    Ok(())
}

fn same_name(a: &PermissionPresetName, b: &PermissionPresetName) -> bool {
    std::mem::discriminant(a) == std::mem::discriminant(b)
}

fn same_network(a: &NetworkMode, b: &NetworkMode) -> bool {
    std::mem::discriminant(a) == std::mem::discriminant(b)
}

fn same_access(a: &CallAccess, b: &CallAccess) -> bool {
    std::mem::discriminant(a) == std::mem::discriminant(b)
}

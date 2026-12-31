use wefton_contracts::platform_policy_records::NetworkMode;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_policy_rules::perm_preset::{
    ApprovalMode, CallAccess, EffectivePermissionPolicy, PermissionPresetName as P,
    PermissionTransition, assert_launch_permitted, assert_permission_transition,
    preset_display_name, preset_table, resolve_effective_policy,
};

fn name_label(name: &P) -> &'static str {
    match name {
        P::ReadOnly => "read-only",
        P::WorkspaceWrite => "workspace-write",
        P::AllowlistWrite => "allowlist-write",
        P::FullAccess => "full-access",
        P::Custom => "custom",
    }
}

fn network_label(network: &Option<NetworkMode>) -> &'static str {
    match network {
        None => "null",
        Some(NetworkMode::None) => "none",
        Some(NetworkMode::Allowlist) => "allowlist",
        Some(NetworkMode::Full) => "full",
    }
}

fn approval_label(approval: &ApprovalMode) -> &'static str {
    match approval {
        ApprovalMode::Ask => "ask",
        ApprovalMode::Never => "never",
    }
}

fn access_label(access: &CallAccess) -> &'static str {
    match access {
        CallAccess::ReadOnly => "read-only",
        CallAccess::WorkspaceWrite => "workspace-write",
        CallAccess::FullAccess => "full-access",
    }
}

fn knobs(
    p: &EffectivePermissionPolicy,
) -> (&'static str, &'static str, &'static str, &'static str, bool) {
    (
        name_label(&p.preset_name),
        network_label(&p.network),
        approval_label(&p.approval),
        access_label(&p.call_access),
        p.stored,
    )
}

fn resolved(
    preset: Option<P>,
    network: Option<NetworkMode>,
    confirmed: bool,
) -> EffectivePermissionPolicy {
    match resolve_effective_policy(preset, network, confirmed) {
        Ok(policy) => policy,
        Err(e) => panic!("expected Ok, got {e:?}"),
    }
}

fn preset_policy(name: P) -> EffectivePermissionPolicy {
    resolved(Some(name), None, false)
}

fn custom(
    network: Option<NetworkMode>,
    approval: ApprovalMode,
    access: CallAccess,
) -> EffectivePermissionPolicy {
    EffectivePermissionPolicy {
        preset_name: P::Custom,
        network,
        approval,
        call_access: access,
        stored: true,
    }
}

fn transition(
    from: EffectivePermissionPolicy,
    to: EffectivePermissionPolicy,
    added: &[&str],
    confirmed: bool,
) -> Result<(), WeftonError> {
    assert_permission_transition(&PermissionTransition {
        from,
        to,
        added_allowlist_destinations: added.iter().map(|d| d.to_string()).collect(),
        confirmed,
    })
}

fn all_names() -> [P; 4] {
    [
        P::ReadOnly,
        P::WorkspaceWrite,
        P::AllowlistWrite,
        P::FullAccess,
    ]
}

fn refusal(result: Result<(), WeftonError>) -> WeftonError {
    match result {
        Err(e) => e,
        Ok(()) => panic!("expected Err(FORBIDDEN) with reason read_only, got Ok"),
    }
}

fn read_only_reason() -> JsonValue {
    JsonValue::String("read_only".to_string())
}

#[test]
fn w227_preset_table_four_rows() {
    let rows: Vec<_> = preset_table()
        .iter()
        .map(|r| {
            let network = Some(match r.network {
                NetworkMode::None => NetworkMode::None,
                NetworkMode::Allowlist => NetworkMode::Allowlist,
                NetworkMode::Full => NetworkMode::Full,
            });
            (
                name_label(&r.name),
                network_label(&network),
                approval_label(&r.approval),
                access_label(&r.call_access),
            )
        })
        .collect();
    assert_eq!(
        rows,
        vec![
            ("read-only", "none", "ask", "read-only"),
            ("workspace-write", "none", "ask", "workspace-write"),
            ("allowlist-write", "allowlist", "ask", "workspace-write"),
            ("full-access", "full", "never", "full-access"),
        ]
    );
}

#[test]
fn w227_new_project_stores_nothing() {
    let policy = resolved(None, None, false);
    assert!(!policy.stored);
    assert!(policy.network.is_none());
    assert!(matches!(policy.approval, ApprovalMode::Ask));
    assert_eq!(
        knobs(&policy),
        ("custom", "null", "ask", "workspace-write", false)
    );
}

#[test]
fn w227_read_only_preset_sets_all_knobs() {
    let policy = preset_policy(P::ReadOnly);
    assert_eq!(
        knobs(&policy),
        ("read-only", "none", "ask", "read-only", true)
    );
}

#[test]
fn w227_workspace_write_preset_sets_all_knobs() {
    let policy = preset_policy(P::WorkspaceWrite);
    assert_eq!(
        knobs(&policy),
        ("workspace-write", "none", "ask", "workspace-write", true)
    );
}

#[test]
fn w227_allowlist_write_preset_sets_all_knobs() {
    let policy = preset_policy(P::AllowlistWrite);
    assert_eq!(
        knobs(&policy),
        (
            "allowlist-write",
            "allowlist",
            "ask",
            "workspace-write",
            true
        )
    );
}

#[test]
fn w227_full_access_preset_sets_all_knobs() {
    let policy = preset_policy(P::FullAccess);
    assert_eq!(
        knobs(&policy),
        ("full-access", "full", "never", "full-access", true)
    );
}

#[test]
fn w227b_confirmed_custom_policy_accepted() {
    let policy = resolved(Some(P::ReadOnly), Some(NetworkMode::Full), true);
    assert!(matches!(policy.preset_name, P::Custom));
    assert!(matches!(policy.network, Some(NetworkMode::Full)));
    assert_eq!(knobs(&policy), ("custom", "full", "ask", "read-only", true));
}

#[test]
fn w227b_matching_explicit_network_no_confirm() {
    let policy = resolved(Some(P::ReadOnly), Some(NetworkMode::None), false);
    assert!(matches!(policy.preset_name, P::ReadOnly));
    assert!(matches!(policy.network, Some(NetworkMode::None)));
}

#[test]
fn w227_display_name_roundtrips_presets() {
    for row in preset_table() {
        let expected = name_label(&row.name);
        let policy = preset_policy(row.name);
        assert_eq!(name_label(&preset_display_name(&policy)), expected);
    }
}

#[test]
fn w227_display_name_custom_full_network_ask() {
    let policy = custom(
        Some(NetworkMode::Full),
        ApprovalMode::Ask,
        CallAccess::FullAccess,
    );
    assert!(matches!(preset_display_name(&policy), P::Custom));
}

#[test]
fn w227_display_name_custom_allowlist_read_only() {
    let policy = custom(
        Some(NetworkMode::Allowlist),
        ApprovalMode::Ask,
        CallAccess::ReadOnly,
    );
    assert!(matches!(preset_display_name(&policy), P::Custom));
}

#[test]
fn w227a_none_to_full_with_confirm_passes() {
    let from = custom(
        Some(NetworkMode::None),
        ApprovalMode::Ask,
        CallAccess::WorkspaceWrite,
    );
    let to = custom(
        Some(NetworkMode::Full),
        ApprovalMode::Ask,
        CallAccess::WorkspaceWrite,
    );
    assert_eq!(transition(from, to, &[], true), Ok(()));
}

#[test]
fn w227a_narrowing_passes_without_confirm() {
    let from = preset_policy(P::WorkspaceWrite);
    let to = custom(
        Some(NetworkMode::None),
        ApprovalMode::Ask,
        CallAccess::ReadOnly,
    );
    assert_eq!(transition(from, to, &[], false), Ok(()));
    let from = custom(
        Some(NetworkMode::Full),
        ApprovalMode::Ask,
        CallAccess::WorkspaceWrite,
    );
    let to = custom(
        Some(NetworkMode::None),
        ApprovalMode::Ask,
        CallAccess::WorkspaceWrite,
    );
    assert_eq!(transition(from, to, &[], false), Ok(()));
}

#[test]
fn w227a_identical_passes_without_confirm() {
    for name in all_names() {
        let label = name_label(&name);
        let again = match label {
            "read-only" => P::ReadOnly,
            "workspace-write" => P::WorkspaceWrite,
            "allowlist-write" => P::AllowlistWrite,
            _ => P::FullAccess,
        };
        let result = transition(preset_policy(name), preset_policy(again), &[], false);
        assert_eq!(result, Ok(()), "identical {label} transition");
    }
}

#[test]
fn w227c_read_only_write_launch_forbidden() {
    let e = refusal(assert_launch_permitted(&preset_policy(P::ReadOnly), true));
    assert_eq!(e.code, ErrorCode::Forbidden);
    assert_eq!(e.details.get("reason"), Some(&read_only_reason()));
}

#[test]
fn w227c_read_only_non_write_launch_ok() {
    assert_eq!(
        assert_launch_permitted(&preset_policy(P::ReadOnly), false),
        Ok(())
    );
}

#[test]
fn w227c_workspace_write_launch_ok() {
    assert_eq!(
        assert_launch_permitted(&preset_policy(P::WorkspaceWrite), true),
        Ok(())
    );
}

#[test]
fn w227c_custom_with_read_only_access_forbidden() {
    let policy = custom(
        Some(NetworkMode::Full),
        ApprovalMode::Ask,
        CallAccess::ReadOnly,
    );
    let e = refusal(assert_launch_permitted(&policy, true));
    assert_eq!(e.code, ErrorCode::Forbidden);
    assert_eq!(e.details.get("reason"), Some(&read_only_reason()));
}

#[test]
fn w227a_keep_widenings_pass_unconfirmed_l13() {
    let read_only = preset_policy(P::ReadOnly);
    assert_eq!(
        transition(read_only, preset_policy(P::WorkspaceWrite), &[], false),
        Ok(())
    );
    let null_network = custom(None, ApprovalMode::Ask, CallAccess::WorkspaceWrite);
    let full = custom(
        Some(NetworkMode::Full),
        ApprovalMode::Ask,
        CallAccess::WorkspaceWrite,
    );
    assert_eq!(transition(null_network, full, &[], false), Ok(()));
    let allow = preset_policy(P::AllowlistWrite);
    let added = &["example.test"];
    assert_eq!(
        transition(allow, preset_policy(P::AllowlistWrite), added, false),
        Ok(())
    );
    let from = custom(
        Some(NetworkMode::Full),
        ApprovalMode::Ask,
        CallAccess::ReadOnly,
    );
    let to = custom(
        Some(NetworkMode::None),
        ApprovalMode::Ask,
        CallAccess::WorkspaceWrite,
    );
    assert_eq!(transition(from, to, &[], false), Ok(()));
}

#[test]
fn w227b_keep_explicit_network_kept_l13() {
    let policy = resolved(Some(P::ReadOnly), Some(NetworkMode::Full), false);
    assert!(matches!(policy.network, Some(NetworkMode::Full)));
    assert_eq!(knobs(&policy), ("custom", "full", "ask", "read-only", true));
}

#[test]
fn e_resolve_custom_name_refused() {
    match resolve_effective_policy(Some(P::Custom), None, false) {
        Err(e) => {
            assert_eq!(e.code, ErrorCode::InvalidInput);
            assert!(e.details.is_empty());
        }
        Ok(p) => panic!("expected Err(INVALID_INPUT), got Ok {:?}", knobs(&p)),
    }
}

#[test]
fn e_resolve_no_preset_with_sandbox_network() {
    let none = resolved(None, Some(NetworkMode::None), false);
    assert_eq!(
        knobs(&none),
        ("workspace-write", "none", "ask", "workspace-write", true)
    );
    let full = resolved(None, Some(NetworkMode::Full), false);
    assert_eq!(
        knobs(&full),
        ("custom", "full", "ask", "workspace-write", true)
    );
    let confirmed = resolved(None, None, true);
    assert_eq!(
        knobs(&confirmed),
        ("custom", "null", "ask", "workspace-write", false)
    );
}

#[test]
fn e_resolve_confirmed_without_conflict() {
    let policy = resolved(Some(P::ReadOnly), None, true);
    assert_eq!(
        knobs(&policy),
        ("read-only", "none", "ask", "read-only", true)
    );
    let matching = resolved(Some(P::AllowlistWrite), Some(NetworkMode::Allowlist), true);
    assert_eq!(
        knobs(&matching),
        (
            "allowlist-write",
            "allowlist",
            "ask",
            "workspace-write",
            true
        )
    );
}

#[test]
fn e_resolve_conflict_reads_custom_even_when_knobs_match_a_row() {
    let policy = resolved(Some(P::AllowlistWrite), Some(NetworkMode::None), false);
    assert_eq!(
        knobs(&policy),
        ("custom", "none", "ask", "workspace-write", true)
    );
    assert!(matches!(preset_display_name(&policy), P::WorkspaceWrite));
}

#[test]
fn e_display_name_edges() {
    let null = custom(None, ApprovalMode::Ask, CallAccess::WorkspaceWrite);
    assert!(matches!(preset_display_name(&null), P::Custom));
    let mut unstored = preset_policy(P::FullAccess);
    unstored.stored = false;
    unstored.preset_name = P::ReadOnly;
    assert!(matches!(preset_display_name(&unstored), P::FullAccess));
    let never = custom(
        Some(NetworkMode::None),
        ApprovalMode::Never,
        CallAccess::ReadOnly,
    );
    assert!(matches!(preset_display_name(&never), P::Custom));
}

#[test]
fn e_launch_other_policies() {
    assert_eq!(
        assert_launch_permitted(&preset_policy(P::FullAccess), true),
        Ok(())
    );
    assert_eq!(
        assert_launch_permitted(&preset_policy(P::AllowlistWrite), true),
        Ok(())
    );
    assert_eq!(
        assert_launch_permitted(&resolved(None, None, false), true),
        Ok(())
    );
    let mut named = preset_policy(P::WorkspaceWrite);
    named.preset_name = P::ReadOnly;
    assert_eq!(assert_launch_permitted(&named, true), Ok(()));
}

#[test]
fn e_transition_destination_texts() {
    for added in [
        &[""][..],
        &[" "][..],
        &["例子.測試"][..],
        &["a.test", "a.test"][..],
    ] {
        let from = preset_policy(P::AllowlistWrite);
        assert_eq!(
            transition(from, preset_policy(P::AllowlistWrite), added, false),
            Ok(())
        );
    }
    let from = custom(None, ApprovalMode::Ask, CallAccess::WorkspaceWrite);
    let to = custom(None, ApprovalMode::Never, CallAccess::FullAccess);
    assert_eq!(transition(from, to, &[], false), Ok(()));
    let from = preset_policy(P::ReadOnly);
    assert_eq!(
        transition(from, preset_policy(P::FullAccess), &[], true),
        Ok(())
    );
}

#[test]
fn e_resolve_absent_network_takes_preset() {
    let policy = resolved(Some(P::FullAccess), None, false);
    assert_eq!(
        knobs(&policy),
        ("full-access", "full", "never", "full-access", true)
    );
}

#[test]
fn e_launch_custom_workspace_write_ok() {
    let policy = custom(
        Some(NetworkMode::Full),
        ApprovalMode::Ask,
        CallAccess::WorkspaceWrite,
    );
    assert_eq!(assert_launch_permitted(&policy, true), Ok(()));
}

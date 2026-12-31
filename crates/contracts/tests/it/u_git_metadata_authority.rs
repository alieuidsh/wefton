use std::collections::BTreeMap;
fn test_policy() -> wefton_contracts::platform_policy_records::EffectivePolicy {
    wefton_contracts::platform_policy_records::EffectivePolicy {
        interface_revision: "test".to_string(),
        schema_version: 1,
        request_id: "test".to_string(),
        scope: wefton_contracts::platform_records::PlatformScope {
            os: "linux".to_string(),
            user_identity: "test".to_string(),
            data_dir_identity: "test".to_string(),
            project_id: None,
        },
        reason_code: "test".to_string(),
        actor_ref: "test".to_string(),
        authorization_revision: 0,
        policy_revision: 0,
        role: "worker".to_string(),
        work_access: "test".to_string(),
        approved_root_identities: vec![],
        reference_roots: vec![],
        review_roots: vec![],
        data_mounts: vec![],
        git_metadata_roots: vec![],
        git_metadata_authority: None,
        state_identity: "test".to_string(),
        version_evidence: None,
        sign_in_store_access_ref: "test".to_string(),
        install_identity: "test".to_string(),
        env_name_allowlist: vec![],
        secret_ref_names: vec![],
        network: wefton_contracts::platform_policy_records::NetworkPolicy {
            mode: wefton_contracts::platform_policy_records::NetworkMode::None,
            domain_policy_ref: None,
            native_cidr_policy_ref: None,
        },
        effective_limits: BTreeMap::new(),
        stop_intent_revision: 0,
    }
}
fn authority() -> wefton_contracts::platform_policy_records::GitMetadataAuthority {
    wefton_contracts::platform_policy_records::GitMetadataAuthority {
        authority_ref: "a".into(),
        owner_agent_id: "owner".into(),
        own_branch_ref: "branch".into(),
        expected_head: "head".into(),
        source_repository_identity: "source".into(),
        copy_worktree_identity: "worktree".into(),
        copy_metadata_identity: "metadata".into(),
    }
}
#[test]
fn authority_clone_and_policy_distinguish_absence() {
    let value = authority();
    assert!(value == value.clone(), "authority clone");
    let absent = test_policy();
    let mut present = absent.clone();
    present.git_metadata_authority = Some(value);
    assert!(absent != present, "policy authority differs");
}

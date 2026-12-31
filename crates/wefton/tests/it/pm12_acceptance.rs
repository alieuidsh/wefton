//! ACCEPTANCE:

use wefton_contracts::platform_policy_records::{EffectivePolicy, NetworkMode, NetworkPolicy};
use wefton_contracts::platform_records::PlatformScope;
use wefton_foundation::core_error::ErrorCode;
use wefton_isolation_rules::iso_policy::{WorkAccess, role_limits};
use wefton_isolation_rules::mount_plan::{
    HostMaskInputs, MountAccess, MountPlan, compute_mounts, host_masks,
};
use wefton_session_rules::role_prompts::{l2_details, prompt};

#[test]
fn n1_dispatcher_checks_brief_without_opening_source() {
    let dispatcher = prompt("dispatcher").unwrap();
    assert!(dispatcher.contains(
        "Check 3 uses only the fixed fields in the brief and the pack; do not open project files, source files or interfaces to check it."
    ));
    for old_instruction in [
        "open every file",
        "locate it and quote",
        "open its nearest existing ancestor",
    ] {
        assert!(!dispatcher.contains(old_instruction), "{old_instruction}");
    }
}

#[test]
fn n2_dispatcher_counts_opaque_entry_names() {
    let dispatcher_l1 = prompt("dispatcher").unwrap();
    assert!(dispatcher_l1.contains("Treat entry files as opaque names."));
    assert!(dispatcher_l1.contains("Accept 0 to 10 entry files."));
    assert!(dispatcher_l1.contains("More than 10 is FAIL."));

    let dispatcher_l2 = l2_details("dispatcher").unwrap();
    let check = dispatcher_l2
        .lines()
        .find(|line| line.starts_with("3. "))
        .unwrap();
    assert!(check.contains("Treat entry files as opaque names."));
    assert!(check.contains("Accept 0 to 10 entry files"));
    assert!(check.contains("More than 10 is FAIL."));

    let files = dispatcher_l2
        .lines()
        .find(|line| line.starts_with("FILES: "))
        .unwrap();
    assert!(files.contains("list entry file names as written in the brief"));
    assert!(files.contains("without opening them or quoting source `file:line`"));
    assert!(files.contains("none when no entry files are named"));
}

#[test]
fn n3_worker_finds_files_and_dependencies_before_editing() {
    let worker = prompt("worker").unwrap();
    assert!(worker.contains("Finding the files and dependencies is your job"));
    assert!(worker.contains(
        "When the brief names no entry files or paths, find the relevant files and dependencies yourself before editing."
    ));
    assert_eq!(prompt("engineer"), Some(worker));
}

#[test]
fn n4_both_role_docs_describe_dispatcher_and_worker_duties() {
    let en = include_str!("../../../../docs/roles.md");
    let zh_tw = include_str!("../../../../docs/roles.zh-TW.md");
    assert!(en.contains("checks only the fixed fields in the brief"));
    assert!(zh_tw.contains("只檢查工單中的固定欄位"));
    assert!(en.contains("Finding the files and dependencies is the worker's job"));
    assert!(zh_tw.contains("員工負責找出相關檔案與相依項目"));
}

#[test]
fn r1_dispatcher_mounts_only_its_pack_folder_read_only() {
    // The dispatcher's approved root is its pack folder; it gets no host view and so no masks.
    let approved_root = "/srv/wefton/dispatch-packs/project-fixture/agent-fixture";
    let mut policy = EffectivePolicy {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req-pm12".into(),
        scope: PlatformScope {
            os: "linux".into(),
            user_identity: "user-fixture".into(),
            data_dir_identity: "data-fixture".into(),
            project_id: Some("project-fixture".into()),
        },
        reason_code: "test-fixture".into(),
        actor_ref: "agent:fixture".into(),
        authorization_revision: 1,
        policy_revision: 1,
        role: "dispatcher".into(),
        work_access: "ro".into(),
        approved_root_identities: vec![approved_root.into()],
        reference_roots: Vec::new(),
        review_roots: Vec::new(),
        data_mounts: Vec::new(),
        git_metadata_roots: Vec::new(),
        git_metadata_authority: None,
        state_identity: "state-fixture".into(),
        version_evidence: None,
        sign_in_store_access_ref: "sign-in-fixture".into(),
        install_identity: "install-fixture".into(),
        env_name_allowlist: Vec::new(),
        secret_ref_names: Vec::new(),
        network: NetworkPolicy {
            mode: NetworkMode::None,
            domain_policy_ref: None,
            native_cidr_policy_ref: None,
        },
        effective_limits: Default::default(),
        stop_intent_revision: 0,
    };
    let host = HostMaskInputs {
        user_homes: &["/home/fixture".into()],
        data_dir: "/wefton-data",
        login_dirs: &["/srv/sign-in".into()],
        host_login_dir: Some("/srv/host-sign-in"),
    };
    let mounts = compute_mounts(&policy, "dispatcher", &host).unwrap();
    assert_eq!(
        mounts,
        [MountPlan {
            source: approved_root.into(),
            target: "/work".into(),
            access: MountAccess::ReadOnly,
            alias: None,
        }]
    );
    assert!(!host_masks(&host).unwrap().is_empty());
    assert!(
        mounts
            .iter()
            .all(|mount| !mount.target.starts_with("/host"))
    );

    policy.work_access = "rw".into();
    let refusal = compute_mounts(&policy, "dispatcher", &host).unwrap_err();
    assert_eq!(refusal.code, ErrorCode::Forbidden);
    assert_eq!(refusal.message, "role cannot write to its worktree");
    assert_eq!(
        role_limits(None, "dispatcher", 0, 0).unwrap().work_access,
        WorkAccess::ReadOnly
    );
}

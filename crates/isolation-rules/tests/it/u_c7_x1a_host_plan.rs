use std::collections::BTreeMap;
use wefton_contracts::platform_policy_records::{EffectivePolicy, NetworkMode, NetworkPolicy};
use wefton_contracts::platform_records::PlatformScope;
use wefton_foundation::core_error::JsonValue;
use wefton_isolation_rules::mount_plan::{HostMaskInputs, MountAccess, compute_mounts};

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

fn scope() -> PlatformScope {
    PlatformScope {
        os: String::new(),
        user_identity: String::new(),
        data_dir_identity: String::new(),
        project_id: None,
    }
}

#[rustfmt::skip]
fn policy(role: &str, access: &str, roots: &[&str], refs: &[&str]) -> EffectivePolicy {
    EffectivePolicy {
        interface_revision: String::new(),
        schema_version: 1,
        request_id: String::new(),
        scope: scope(),
        reason_code: String::new(),
        actor_ref: String::new(),
        authorization_revision: 0,
        policy_revision: 0,
        role: role.to_string(),
        work_access: access.to_string(),
        approved_root_identities: strings(roots),
        reference_roots: strings(refs),
        review_roots: Vec::new(),
        data_mounts: Vec::new(),
        git_metadata_roots: Vec::new(),
        git_metadata_authority: None,
        state_identity: "state-1".to_string(),
        version_evidence: None, sign_in_store_access_ref: String::new(),
        install_identity: String::new(),
        env_name_allowlist: Vec::new(),
        secret_ref_names: Vec::new(),
        network: NetworkPolicy {
            mode: NetworkMode::Full,
            domain_policy_ref: None,
            native_cidr_policy_ref: None,
        },
        effective_limits: BTreeMap::new(),
        stop_intent_revision: 0,
    }
}

#[test]
fn t1_host_bind_for_each_role() {
    for role in ["worker", "reviewer"] {
        let access = if role == "reviewer" { "ro" } else { "rw" };
        let p = policy(role, access, &["/worktree"], &[]);
        let input = HostMaskInputs {
            user_homes: &[],
            data_dir: "/data/wefton",
            login_dirs: &[],
            host_login_dir: None,
        };
        let mounts = compute_mounts(&p, role, &input).unwrap();
        let host: Vec<_> = mounts.iter().filter(|m| m.target == "/host").collect();
        assert_eq!(host.len(), 1);
        assert_eq!(host[0].source, "");
        assert_eq!(host[0].access, MountAccess::ReadOnly);
    }
}

#[test]
fn t2_only_work_can_be_writable() {
    let p = policy("worker", "rw", &["/worktree"], &[]);
    let input = HostMaskInputs {
        user_homes: &[],
        data_dir: "/data/wefton",
        login_dirs: &[],
        host_login_dir: None,
    };
    let mounts = compute_mounts(&p, "worker", &input).unwrap();
    assert_eq!(
        mounts
            .iter()
            .filter(|m| m.access == MountAccess::ReadWrite)
            .map(|m| m.target.as_str())
            .collect::<Vec<_>>(),
        vec!["/work"]
    );
}

#[test]
fn t3_fixed_masks_and_login_paths() {
    let p = policy("worker", "rw", &["/worktree"], &[]);
    let homes = vec!["/home/alice".into(), "/home/bob".into()];
    let logins = vec!["/var/login".into(), "volume:wefton-login-codex".into()];
    let input = HostMaskInputs {
        user_homes: &homes,
        data_dir: "/data/wefton",
        login_dirs: &logins,
        host_login_dir: Some("/var/signin"),
    };
    let mounts = compute_mounts(&p, "worker", &input).unwrap();
    for home in ["/home/alice", "/home/bob"] {
        for name in ["logins", ".codex", ".ssh", "auth", "credentials"] {
            assert!(
                mounts
                    .iter()
                    .any(|m| m.target == format!("/host{home}/{name}")
                        && m.access == MountAccess::MaskDirectory)
            );
        }
    }
    assert!(
        mounts
            .iter()
            .any(|m| m.target == "/host/data/wefton" && m.access == MountAccess::MaskDirectory)
    );
    for root in ["/home/alice", "/home/bob"] {
        for name in [
            "credentials.json",
            ".credentials.json",
            "secret.key",
            "secrets.env",
            "audit.jsonl",
            "audit.log",
        ] {
            assert!(
                mounts
                    .iter()
                    .any(|m| m.target == format!("/host{root}/{name}")
                        && m.access == MountAccess::MaskFile)
            );
        }
    }
    for path in ["/host/var/login", "/host/var/signin"] {
        assert!(
            mounts
                .iter()
                .any(|m| m.target == path && m.access == MountAccess::MaskDirectory)
        );
    }
    for path in ["/host/var/login/auth.json", "/host/var/signin/auth.json"] {
        assert!(
            mounts
                .iter()
                .any(|m| m.target == path && m.access == MountAccess::MaskFile)
        );
    }
    assert!(!mounts.iter().any(|m| m.target.contains("volume:")));
}

#[test]
fn trailing_slashes_produce_normalized_mask_targets() {
    let p = policy("worker", "rw", &["/worktree"], &[]);
    let homes = vec!["/home/a/".into()];
    let logins = vec!["/var/login/".into()];
    let input = HostMaskInputs {
        user_homes: &homes,
        data_dir: "/data/wefton/",
        login_dirs: &logins,
        host_login_dir: Some("/var/signin/"),
    };
    let mounts = compute_mounts(&p, "worker", &input).unwrap();
    for expected in [
        "/host/home/a/.codex",
        "/host/data/wefton",
        "/host/var/login/auth.json",
        "/host/var/signin/auth.json",
    ] {
        assert!(mounts.iter().any(|m| m.target == expected));
    }
    assert!(mounts.iter().all(|m| !m.target.contains("//")));
}

#[test]
fn t4_invalid_paths_refuse_plan() {
    let p = policy("worker", "rw", &["/worktree"], &[]);
    for bad in ["relative", "/home/../etc", "/home/a:bad"] {
        let homes = vec![bad.into()];
        let input = HostMaskInputs {
            user_homes: &homes,
            data_dir: "/data/wefton",
            login_dirs: &[],
            host_login_dir: None,
        };
        let error = compute_mounts(&p, "worker", &input).unwrap_err();
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("host_mask_invalid".into()))
        );
    }
}

#[test]
fn t5_missing_paths_are_still_masked() {
    let p = policy("worker", "rw", &["/worktree"], &[]);
    let homes = vec!["/missing-c7-x1a-user".into()];
    let input = HostMaskInputs {
        user_homes: &homes,
        data_dir: "/missing-c7-x1a-data",
        login_dirs: &[],
        host_login_dir: Some("/missing-c7-x1a-login"),
    };
    let mounts = compute_mounts(&p, "worker", &input).unwrap();
    assert!(
        mounts
            .iter()
            .any(|m| m.target == "/host/missing-c7-x1a-user/.codex"
                && m.access == MountAccess::MaskDirectory)
    );
    assert!(
        mounts
            .iter()
            .any(|m| m.target == "/host/missing-c7-x1a-data"
                && m.access == MountAccess::MaskDirectory)
    );
    assert!(mounts.iter().any(
        |m| m.target == "/host/missing-c7-x1a-login" && m.access == MountAccess::MaskDirectory
    ));
}

#[cfg(unix)]
const MASK_READ_SCRIPT: &str = r#"for p in "$@"; do
    if [ -d "$p" ]; then
        x=$(ls -A "$p" && printf .) || exit 1
    else
        x=$(cat "$p" && printf .) || exit 1
    fi
    [ "$x" = . ] || exit 1
done"#;

#[cfg(unix)]
#[test]
fn mask_read_script_detects_content_with_spaced_paths() {
    let root = std::env::temp_dir().join(format!(
        "wefton-mask-script-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let dir = root.join("empty dir");
    let file = root.join("empty file");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(&file, "").unwrap();
    let run = || {
        std::process::Command::new("sh")
            .args(["-c", MASK_READ_SCRIPT, "sh"])
            .args([&dir, &file])
            .status()
            .unwrap()
            .success()
    };
    assert!(run());
    std::fs::write(&file, "\n").unwrap();
    assert!(!run());
    std::fs::write(&file, "").unwrap();
    std::fs::write(dir.join("secret"), "content").unwrap();
    assert!(!run());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn inventory_directory_mask_wins_over_ambiguous_credentials_file() {
    let p = policy("worker", "rw", &["/worktree"], &[]);
    let homes = vec!["/home/a".into()];
    let logins = vec!["/home/a/credentials".into(), "/home/a/logins".into()];
    let input = HostMaskInputs {
        user_homes: &homes,
        data_dir: "/data/wefton",
        login_dirs: &logins,
        host_login_dir: None,
    };
    let mounts = compute_mounts(&p, "worker", &input).unwrap();
    assert!(
        mounts
            .iter()
            .any(|m| m.target == "/host/home/a/credentials"
                && m.access == MountAccess::MaskDirectory)
    );
    assert!(
        !mounts
            .iter()
            .any(|m| m.target == "/host/home/a/credentials" && m.access == MountAccess::MaskFile)
    );
    assert!(
        mounts
            .iter()
            .any(|m| m.target == "/host/home/a/logins" && m.access == MountAccess::MaskDirectory)
    );
}

#[test]
fn account_home_at_root_uses_single_slash_masks() {
    let p = policy("worker", "rw", &["/worktree"], &[]);
    let homes = vec!["/".into()];
    let input = HostMaskInputs {
        user_homes: &homes,
        data_dir: "/data/wefton",
        login_dirs: &[],
        host_login_dir: None,
    };
    let mounts = compute_mounts(&p, "worker", &input).unwrap();
    assert!(
        mounts
            .iter()
            .any(|m| m.target == "/host/.ssh" && m.access == MountAccess::MaskDirectory)
    );
}

#[test]
fn dg_audit_a9_masks_the_data_folder_with_its_audit_files() {
    let p = policy("worker", "rw", &["/worktree"], &[]);
    let input = HostMaskInputs {
        user_homes: &[],
        data_dir: "/資料 dir/data",
        login_dirs: &[],
        host_login_dir: None,
    };
    let mounts = compute_mounts(&p, "worker", &input).expect("mounts");
    assert!(
        mounts
            .iter()
            .any(|m| m.target == "/host/資料 dir/data" && m.access == MountAccess::MaskDirectory)
    );
}

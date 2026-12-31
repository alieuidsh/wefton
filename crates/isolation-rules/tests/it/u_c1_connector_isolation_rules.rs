use std::collections::BTreeMap;
use wefton_contracts::platform_policy_records::NetworkMode;
use wefton_isolation_rules::egress_rules::{build_proxy_config, merge_connector_hosts};
use wefton_isolation_rules::iso_policy::{EgressPolicy, SandboxKind, SandboxPolicy};
fn sandbox_network(mode: NetworkMode) -> SandboxPolicy {
    SandboxPolicy {
        kind: SandboxKind::Container,
        runtime: "bubblewrap".into(),
        executable: "/usr/bin/bwrap".into(),
        image: "img".into(),
        network: mode.clone(),
        memory: None,
        cpus: None,
        pids_limit: None,
        roles: BTreeMap::new(),
        state_dirs: BTreeMap::new(),
        login_dirs: BTreeMap::new(),
        worktree_roots: Vec::new(),
        data_mounts: Vec::new(),
        userns: None,
        selinux_label: None,
        egress: if mode == NetworkMode::Allowlist {
            Some(EgressPolicy {
                allow: Vec::new(),
                per_runtime: BTreeMap::new(),
                ports: vec![443],
                proxy_port: 3128,
                dns: Vec::new(),
                max_labels: 4,
                log_only: false,
            })
        } else {
            None
        },
        project_setup: None,
        env_forward: Vec::new(),
        project_mcp: None,
    }
}

#[test]
fn connector_hosts_are_normalized_and_denies_win() {
    let sandbox = sandbox_network(NetworkMode::Allowlist);
    let proxy = build_proxy_config(&sandbox, &[], &[], &[]).unwrap();
    let hosts = vec!["MCP.Example.com".into(), "blocked.example.com".into()];
    let merged =
        merge_connector_hosts(&sandbox, &["BLOCKED.EXAMPLE.COM".into()], &proxy, &hosts).unwrap();
    assert_eq!(merged.config.allow, vec!["mcp.example.com"]);
    assert_eq!(
        merged.effective.sources["mcp.example.com"],
        vec!["connector"]
    );
    assert!(
        !merged
            .effective
            .domains
            .contains(&"blocked.example.com".to_string())
    );
    assert_eq!(merged.effective.missing, proxy.effective.missing);
}

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use wefton_contracts::platform_policy_records::NetworkMode;
use wefton_contracts::platform_records::{
    BackendProbeRequest, BackendProbeResult, BoundedExecRequest, NetworkApplyRequest,
};
use wefton_execution_ports::isolation_backend::{
    BoundedExecResult, IsolationBackend, NetworkApplyResult,
};
use wefton_foundation::core_error::WeftonError;
use wefton_isolation::egress::egress_for_connector_launch;
use wefton_isolation_rules::egress_rules::build_proxy_config;
use wefton_isolation_rules::iso_policy::{EgressPolicy, SandboxKind, SandboxPolicy};
type R<T> = Result<T, WeftonError>;
type Domains = BTreeMap<String, wefton_isolation_rules::egress_rules::VerifiedDomainRecord>;
type EffectiveAllowlistFn = fn(
    &EgressPolicy,
    &[String],
    &Domains,
    &[String],
) -> R<wefton_isolation_rules::egress_rules::EffectiveAllowlist>;
type BuildProxyConfigFn = fn(
    &SandboxPolicy,
    &[String],
    &[String],
    &[String],
) -> R<wefton_isolation_rules::egress_rules::ProxyConfigResult>;
type EnsureEgressFn = fn(
    &dyn IsolationBackend,
    &SandboxPolicy,
    &str,
    &[String],
    &[String],
    &mut dyn FnMut(wefton_isolation::egress::EgressEvent),
) -> R<wefton_isolation::egress::EgressStart>;
type EgressForLaunchFn = fn(
    &dyn IsolationBackend,
    &SandboxPolicy,
    &str,
    &[String],
    &[String],
    &mut dyn FnMut(wefton_isolation::egress::EgressEvent),
) -> R<Option<wefton_isolation::egress::EgressStart>>;

struct FakeEngine {
    calls: AtomicUsize,
}

impl FakeEngine {
    fn new() -> Self {
        Self {
            calls: AtomicUsize::new(0),
        }
    }

    fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn touch(&self) {
        self.calls.fetch_add(1, Ordering::SeqCst);
    }
}

impl IsolationBackend for FakeEngine {
    fn engine_command(
        &self,
        _argv: &[String],
        _timeout: std::time::Duration,
    ) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> {
        self.touch();
        panic!("engine call")
    }

    fn probe(&self, _request: &BackendProbeRequest) -> Result<BackendProbeResult, WeftonError> {
        self.touch();
        panic!("engine call")
    }

    fn spawn(
        &self,
        _request: &wefton_contracts::platform_records::BackendSpawnRequest,
    ) -> wefton_contracts::platform_records::BackendLaunchResult {
        self.touch();
        panic!("engine call")
    }

    fn network_apply(
        &self,
        _request: &NetworkApplyRequest,
    ) -> Result<NetworkApplyResult, WeftonError> {
        self.touch();
        panic!("engine call")
    }

    fn exec_bounded(
        &self,
        _request: &BoundedExecRequest,
    ) -> Result<BoundedExecResult, WeftonError> {
        self.touch();
        panic!("engine call")
    }
}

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
fn connector_launch_modes_fail_closed() {
    let engine = FakeEngine::new();
    let allow = sandbox_network(NetworkMode::Allowlist);
    let proxy = build_proxy_config(&allow, &[], &[], &[]).unwrap();
    let hosts = vec!["connector.example".to_string()];
    let mut event = |_| panic!("unexpected event");
    for mode in [NetworkMode::Full, NetworkMode::None] {
        assert!(matches!(
            egress_for_connector_launch(
                &engine,
                &sandbox_network(mode),
                "p",
                &proxy,
                &[],
                &hosts,
                &mut event
            ),
            Ok(None)
        ));
    }
    assert!(
        egress_for_connector_launch(&engine, &allow, "p", &proxy, &[], &hosts, &mut event).is_err()
    );
    assert_eq!(engine.call_count(), 0);
}
#[test]
fn existing_egress_functions_are_usable() {
    let _: EffectiveAllowlistFn = wefton_isolation_rules::egress_rules::effective_allowlist;
    let _: BuildProxyConfigFn = wefton_isolation_rules::egress_rules::build_proxy_config;
    let _: EnsureEgressFn = wefton_isolation::egress::ensure_egress;
    let _: EgressForLaunchFn = wefton_isolation::egress::egress_for_launch;
}
